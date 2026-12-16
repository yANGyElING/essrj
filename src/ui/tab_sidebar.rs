use gpui::{
    AnimationExt as _, AnyElement, Axis, Bounds, Context, DispatchPhase, Div, ExternalPaths,
    FontWeight, InteractiveElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, SharedString, Stateful, Window, canvas, deferred, div, prelude::*, px, radians,
};
use gpui_component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent};
use gpui_component::menu::{ContextMenu, ContextMenuExt as _, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use std::path::{Path, PathBuf};

use crate::core::config::Config;
use crate::core::group_key::{
    AutoKey, GroupId, GroupKey, PinnedGroup, WorkspaceGroups, auto_key, auto_names, pinned_names,
    place,
};
use crate::terminal::git_status::GitStatusCache;
use crate::ui::app::{RenameSurface, TITLE_BAR_BORDER, Tab, TitleStripRow as _, Tty7App};
use crate::ui::hints::tab_badge_label;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::reorder::{self, Reorder, Surface};
use crate::ui::right_panel::RESIZE_HANDLE_WIDTH;
use crate::ui::sidebar_motion::{
    MOVE, MOVE_MS, SELECTION_TRAVEL, STATE, STATE_MS, StickyValue, sticky, sticky_animation,
};
use crate::ui::sidebar_width::{
    DRAG_FOLLOW_OMEGA, FIT_SPRING, FOLLOW_LAND, FOLLOW_SPRING, FitKey, SNAP_RADIUS, WidthDrag,
    WidthFollower, WidthSpring, icon_only, icon_rest, ideal_px, magnet_strength, rail_max_px,
    should_collapse,
};
use crate::ui::tab_strip::{
    DragCard, DragTab, attention_badge_rgb, badge_motion_enabled, elide_keep_edges, elide_label,
    measure_text,
};

pub(crate) const MIN_SIDEBAR_WIDTH: f32 = 180.;

/// The rail's ceiling, from the window and what the columns beside it already
/// claim. The mouse handlers only see a `Window`, so they need this without
/// the app's context; the layout uses the same inputs, so the two cannot
/// disagree about how wide the rail may be painted.
fn rail_ceiling(window: &Window, others_floor: f32) -> f32 {
    let viewport = window.viewport_size().width.as_f32();
    rail_max_px(
        viewport,
        crate::ui::app::side_panel_max(viewport, MIN_SIDEBAR_WIDTH, others_floor),
    )
}

/// Everything a row spends on something other than its title: the hairline,
/// the list's side rhythm, the row's own padding, the session slot and its
/// gap, and the trailing mark's column and gap. The width that fits a title is
/// this plus the title itself.
const ROW_CHROME: f32 = row_metrics::BORDER
    + 2. * row_metrics::LIST_PAD
    + 2. * row_metrics::ROW_PAD
    + row_metrics::AVATAR
    + row_metrics::GAP
    + row_metrics::STATUS
    + row_metrics::GAP;

const GRAB_HANDLE_W: f32 = 48.;

/// Air between two session rows, so a hovered row never fuses with the
/// selected one into a single block. 46 for the row plus this 3px is the
/// list's 49px pitch.
pub(crate) const ROW_GAP: f32 = 3.;

/// What marks a kept group, and what the header button that keeps one reads.
///
/// A pin, drawn: it names what was done to the group, where the `◆` it
/// replaced only said "different". With no line between kept and derived
/// groups it is also the only thing that tells the two apart, so every kept
/// group carries it.
const PIN_MARK: &str = "icons/pin.svg";

/// The mark's size: the header's 11px text, like a row's branch icon.
const PIN_MARK_SIZE: f32 = 10.;

/// A 48px block that is not a session row: the empty list's floor and the
/// divider's drag area.
const ROW_HEIGHT: f32 = 48.;

/// One session row, named or not. Two lines of title and directory are 34,
/// leaving 6 above and below, and a list whose rows never change height needs
/// no interpolation, no group-fold sum and no selection pill of a second size.
const ROW_HEIGHT_SESSION: f32 = 46.;

/// Single-column icon rail tile geometry: `44 × 38` rounded tiles centred on
/// the rail's vertical axis, framing the `28 × 23` front card cleanly.
const ICON_RAIL_TILE_W: f32 = 44.;
const ICON_RAIL_TILE_H: f32 = 38.;
const ICON_RAIL_GAP: f32 = 4.;
const ICON_RAIL_GROUP_H: f32 = 14.;
const ICON_RAIL_BRAND_SIZE: f32 = 28.;

/// The selected row's surface as it crosses the list.
///
/// It is one element for the whole list, not a child of the selected row: a
/// row's pill paints inside that row, so going down the list and coming back
/// up put the outgoing and incoming pills in a different order. Here `from`
/// and `to` are the list's content coordinates — the space an absolutely
/// positioned child is laid out in — so scrolling carries the pill with the
/// rows and only a row actually moving changes them.
#[derive(Clone, Copy)]
pub(crate) struct PillTravel {
    /// The tab the selection is on.
    tab: Option<tty7_core::core::machine::TabId>,
    /// Where the pill is and where it is heading, in the list's content
    /// coordinates, on the [`SELECTION_TRAVEL`] beat.
    spring: StickyValue,
}

impl Default for PillTravel {
    fn default() -> Self {
        Self {
            tab: None,
            spring: StickyValue::new(0.).with_length(SELECTION_TRAVEL),
        }
    }
}

impl PillTravel {
    /// Follow a selection on `tab`, whose row starts at `top`. With motion
    /// off, or with nowhere to come from, the pill simply appears.
    pub(crate) fn advance(
        mut self,
        tab: Option<tty7_core::core::machine::TabId>,
        top: Option<f32>,
        motion: bool,
    ) -> Self {
        let Some(top) = top else {
            // The row is not drawn this frame (filtered away, folded, or the
            // tab is gone). Draw nothing and land the crossing: leaving the
            // clock running would ask for a frame every frame while the row
            // stays hidden. When the row comes back it snaps into place — and
            // it remembers which tab was selected meanwhile, or the selection
            // made under the filter would look like a fresh crossing.
            self.tab = tab;
            self.spring.land(self.spring.target());
            return self;
        };
        let now = Instant::now();
        if !motion {
            self.tab = tab;
            self.spring = StickyValue::new(top).with_length(SELECTION_TRAVEL);
            return self;
        }
        if self.tab != tab {
            // A new selection: cross from wherever the old pill was drawn, so
            // a selection switched again mid-crossing continues from the
            // frame the user saw rather than from the old row. The first
            // selection, and a switch of half a pixel, simply appears.
            let appeared = self.tab.is_none();
            let drawn = self.spring.value(now);
            self.tab = tab;
            if appeared || (drawn - top).abs() <= 0.5 {
                self.spring.land(top);
            } else {
                self.spring.set(top, now);
            }
        } else if (self.spring.target() - top).abs() > 0.01 {
            // The same row was laid out somewhere else (a row above it
            // unfolded, a group folded, a reorder landed). Retarget without
            // touching the clock: restarting it here would reset the crossing
            // on every frame a row is still moving.
            if self.spring.travelling(now) {
                self.spring.retarget(top);
            } else {
                self.spring.land(top);
            }
        }
        self
    }

    /// Whether the pill still needs frames. A landed travel returns false, so
    /// the rail stops asking for them.
    pub(crate) fn moving(&self) -> bool {
        self.spring.travelling(Instant::now())
    }

    /// Where the pill is drawn this frame, in the list's content coordinates.
    pub(crate) fn y(&self) -> f32 {
        self.spring.value(Instant::now())
    }
}

/// A deliberate separation between group blocks.
const GROUP_GAP: f32 = 12.;

/// Group headers are the primary visual anchor of a grouped sidebar.
const HEADER_HEIGHT: f32 = 22.;

/// The pool the tab list's own group draws its name from.
const DEFAULT_GROUP_NAMES: &[&str] = &[
    "Nova", "Lumen", "Iris", "Atlas", "Juno", "Echo", "Milo", "Sable", "Orbit", "Pico",
];

/// The default group's name, picked once per process.
///
/// The list used to be captioned "EMMA", a product name that read as a section
/// label rather than as a group holding tabs. A name from the pool makes it a
/// peer of the groups below it. Drawn from the clock rather than a `rand`
/// dependency: this is a name, not a secret, and it must not change while the
/// rail is on screen — hence once per process, not once per frame.
pub(crate) fn default_group_name() -> SharedString {
    static NAME: std::sync::OnceLock<SharedString> = std::sync::OnceLock::new();
    NAME.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        SharedString::from(
            DEFAULT_GROUP_NAMES[(nanos % DEFAULT_GROUP_NAMES.len() as u128) as usize],
        )
    })
    .clone()
}

/// Branch and other metadata use the compact mono scale.
const META_REM: f32 = 0.625;

/// The rail's side inset, for its header tiles and controls.
const RAIL_INSET: f32 = 8.;

/// Days since the Unix epoch for the local calendar date.
/// A session row's second line names the directory the session runs in. The
/// panes of a split session are carried by the stack in the icon slot instead.
fn second_line(text: String, cx: &gpui::App) -> gpui::Div {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .w_full()
        .min_w_0()
        .items_center()
        .gap(px(3.))
        .text_xs()
        .line_height(px(15.))
        .text_color(muted)
        // A definite width is what lets truncate() ellipsize: without it the
        // text measures at ~0 and only the ellipsis itself gets drawn.
        .child(div().w_full().min_w_0().truncate().child(text))
}

/// The title a session states for itself, when that is a name rather than a
/// restatement of its directory: a program's own title (`vim`, `npm run dev`),
/// or — for a remote pane — the machine its `user@host:~/dir` title leads with.
///
/// A title that is only a path says what the second line already says, so it
/// is not worth the row above it. The machine is the exception: a remote title
/// carries it and nothing else in the row can.
fn stated_title(view: &tty7_core::core::tab_view::TabView, remote: bool) -> Option<String> {
    use tty7_core::core::tab_view::{TabLabel, strip_host_prefix};

    let raw = match view.label() {
        TabLabel::Osc(title) => title.trim(),
        _ => return None,
    };
    let tail = strip_host_prefix(raw).trim();
    if !tail.is_empty() && !tail.contains(['/', '\\']) {
        return Some(tail.to_string());
    }
    let (head, _) = raw.split_once(':')?;
    let head = head.trim();
    (remote && head.contains('@') && !head.contains(['/', '\\'])).then(|| head.to_string())
}

pub(crate) fn tabular() -> gpui::FontFeatures {
    gpui::FontFeatures(std::sync::Arc::new(vec![("tnum".to_string(), 1)]))
}

/// The row chrome the text budget has to be measured around. These are the
/// numbers the layout below is built from, not a second guess at it — a row
/// that elides against a budget wider than it really has falls back to CSS
/// truncation, which drops the tail this whole module exists to keep.
mod row_metrics {
    /// The sidebar keeps its hairline boundary; text measurement includes it.
    pub(super) const BORDER: f32 = 1.;
    /// The scrolling list uses the rail's own side rhythm.
    pub(super) const LIST_PAD: f32 = crate::ui::sidebar_rows::row_metrics::LIST_PAD;
    /// Fixed pixel padding shared by session rows and navigation rows.
    pub(super) const ROW_PAD: f32 = crate::ui::sidebar_rows::row_metrics::ROW_PAD;
    /// The slot the session's card stack sits in: a front card and the two
    /// slivers behind it fill it exactly, so a label starts at the same x
    /// however many panes the session has.
    pub(super) const AVATAR: f32 = crate::ui::sidebar_panes::STACK_SLOT;
    /// The fixed gap between the icon slot and the label.
    pub(super) const GAP: f32 = 6.;
    /// One trailing column for status marks, Inbox counts, group chevrons
    /// and the section actions. A mark's own width never moves its centre.
    pub(super) const STATUS: f32 = 20.;
    /// The ⌘N badge occupies the same trailing column.
    pub(super) const BADGE: f32 = STATUS;
    /// The zoom mark, when the tab has a pane zoomed over the others.
    pub(super) const ZOOM: f32 = 16.;
    /// `gap_1p5`, between a branch and the counts after it.
    pub(super) const META_GAP: f32 = 6.;
    /// `px(row_metrics::ROW_PAD)` on a group header.
    pub(super) const HEADER_PAD: f32 = 2. * ROW_PAD;
    /// The chevron a header opens with, and the pin that marks a folder
    /// group: both `xsmall` icons, which resolve to 12px.
    pub(super) const HEADER_ICON: f32 = 10.;

    /// What a row can spend on text, before the badge is taken out.
    pub(super) const fn text_budget(width: f32) -> f32 {
        width - BORDER - 2. * LIST_PAD - 2. * ROW_PAD - AVATAR - GAP
    }

    /// What a group header can spend on its name and the branch beside it.
    /// The chevron, pin and folded row count come off at the call site.
    /// The chevron reserves its slot in both states so expanding does not
    /// change the header's text geometry.
    pub(super) const fn header_budget(width: f32) -> f32 {
        width - BORDER - 2. * LIST_PAD - HEADER_PAD
    }
}

/// The narrowest a group's heading is allowed to get: three or four capitals
/// and an ellipsis, which is still a name and not a stub.
const HEADER_NAME_FLOOR: f32 = 40.;

/// The narrowest a row's title is allowed to get before the controls at the
/// row's trailing end take their space.
const ROW_TITLE_FLOOR: f32 = 48.;

/// What a diff's counts occupy on a line, measured against real glyphs: the
/// two numbers, the gap between them when both are drawn, and the gap that
/// separates them from the branch. They never wrap and never shrink, so this
/// is the width a branch has to be elided around — on a row and on the group
/// header that lifts the branch off its rows alike.
fn counts_width(
    ts: &gpui::WindowTextSystem,
    font: &gpui::Font,
    size: f32,
    status: &crate::terminal::git_status::GitStatus,
) -> f32 {
    let mut w = 0.;
    if status.added > 0 {
        w += measure_text(ts, font, size, &format!("+{}", status.added));
    }
    if status.removed > 0 {
        w += measure_text(ts, font, size, &format!("−{}", status.removed));
    }
    if status.added > 0 && status.removed > 0 {
        w += row_metrics::META_GAP;
    }
    if w > 0. {
        w += row_metrics::META_GAP;
    }
    w
}

/// The branch a whole group shares, lifted off its rows so it does not
/// repeat under every one of them. The header no longer prints it; its diff
/// opens from the group menu instead.
struct SharedGit {
    /// Where the group menu opens the diff overlay, if the setting allows one.
    click: Option<(crate::ui::host_ops::HostId, PathBuf)>,
    /// Every row the group counts, drawn or folded away.
    rows: Vec<usize>,
}

/// The shared branch's diff, handed to the group menu now that the header
/// carries no git text.
#[derive(Clone)]
struct GroupDiff {
    host: crate::ui::host_ops::HostId,
    cwd: PathBuf,
    rows: Vec<usize>,
}

#[derive(Clone)]
pub(crate) struct DragGroup;

impl Render for DragGroup {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Tty7App {
    /// Whether the tab rail is on screen — the same three conditions `render`
    /// assembles the layout from, in one place the panel opposite can ask.
    pub(crate) fn sidebar_open(&self, cx: &gpui::App) -> bool {
        cx.global::<Config>().tab_bar_position == crate::core::config::TabBarPosition::Left
            && !self.tabs.is_empty()
            && !self.sidebar_collapsed
    }

    /// Whether the rail still owns space this frame: open, or finishing its
    /// exit. The layout keeps reserving the shrinking width while the surface
    /// fades, so the terminal reclaims columns gradually instead of at once.
    pub(crate) fn sidebar_present(&self, cx: &gpui::App) -> bool {
        self.sidebar_open(cx)
            || self
                .sidebar_motion
                .filter(|_| self.sidebar_motion_enabled())
                .is_some_and(|motion| motion.closing)
    }

    /// The width the rail occupies in the layout right now. The wrapper takes
    /// this; the content keeps `sidebar_px` (full width) and is clipped, so
    /// text does not re-elide on every frame of the spring.
    pub(crate) fn sidebar_drawn_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        let full = self.sidebar_px(window, cx);
        let Some(motion) = self
            .sidebar_motion
            .filter(|_| self.sidebar_motion_enabled())
        else {
            return if self.sidebar_open(cx) { full } else { 0. };
        };
        full * motion.visible()
    }

    /// What the right panel has reserved, from the sidebar's point of view.
    pub(crate) fn right_panel_floor(&self, window: &Window, cx: &gpui::App) -> f32 {
        if self.right_panel_present(cx) {
            self.right_panel_min_px(window, cx)
        } else {
            0.
        }
    }

    pub(crate) fn sidebar_max_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        rail_max_px(
            window.viewport_size().width.as_f32(),
            crate::ui::app::side_panel_max(
                window.viewport_size().width.as_f32(),
                MIN_SIDEBAR_WIDTH,
                self.right_panel_floor(window, cx) + self.document_floor(cx),
            ),
        )
    }

    /// The width the titles ask the rail to snap to, measured now. A collapsed
    /// rail is not rendered, so the remembered centre can be stale by the time
    /// the user reopens it.
    pub(crate) fn sidebar_ideal_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        let titles: Vec<String> = self
            .sidebar_titles(window, cx)
            .into_iter()
            .map(|row| row.0)
            .collect();
        self.measured_sidebar_ideal(window, cx, &titles)
    }

    fn measured_sidebar_ideal(&self, window: &Window, cx: &gpui::App, titles: &[String]) -> f32 {
        let viewport = window.viewport_size().width.as_f32();
        let layout_max = self.sidebar_max_px(window, cx);
        let key = FitKey::new(
            titles,
            &cx.theme().font_family,
            window.rem_size().as_f32(),
            viewport,
            layout_max,
        );
        if let Some((_, ideal)) = self
            .sidebar_width_fit
            .borrow()
            .as_ref()
            .filter(|(seen, _)| *seen == key)
        {
            return *ideal;
        }
        let title_font = gpui::Font {
            family: cx.theme().font_family.clone(),
            features: Default::default(),
            fallbacks: None,
            weight: FontWeight::MEDIUM,
            style: Default::default(),
        };
        let title_size = 0.78125 * window.rem_size().as_f32();
        let mut widths: Vec<f32> = titles
            .iter()
            .map(|title| measure_text(window.text_system(), &title_font, title_size, title))
            .collect();
        let ideal = ideal_px(&mut widths, ROW_CHROME, viewport, layout_max);
        *self.sidebar_width_fit.borrow_mut() = Some((key, ideal));
        ideal
    }

    /// Sample the width spring. Called by the parent before it reads
    /// [`Self::sidebar_px`], because the terminal's budget and the rail's box
    /// have to come from the same instant of the spring.
    pub(crate) fn sidebar_width_tick(&self, window: &mut Window) {
        let now = Instant::now();
        if self.sidebar_dragging.get() {
            let Some(mut follower) = self.sidebar_width_follow.borrow_mut().take() else {
                return;
            };
            let drawn = follower.advance(now);
            let running = !follower.landed(now);
            self.sidebar_width.set(drawn);
            *self.sidebar_width_follow.borrow_mut() = Some(follower);
            if running {
                window.request_animation_frame();
            }
            return;
        }
        let Some(spring) = *self.sidebar_width_spring.borrow() else {
            return;
        };
        self.sidebar_width.set(spring.value(now));
        if spring.running(now) {
            window.request_animation_frame();
        } else {
            self.sidebar_width_spring.borrow_mut().take();
        }
    }

    /// How wide the sidebar is drawn: the live cell, held between the divider's
    /// floor and the rail's own ceiling (which already accounts for what the
    /// rest of the window leaves free). Read here rather than clamped at each
    /// caller so the document column's budget and the sidebar itself can never
    /// disagree about how much width is already spoken for.
    pub(crate) fn sidebar_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        let max = self.sidebar_max_px(window, cx);
        if self.sidebar_rename_expands_rail() {
            return crate::ui::sidebar_width::COMFY.min(max);
        }
        self.sidebar_width
            .get()
            .clamp(row_metrics::AVATAR * 1.2, max)
    }

    fn sidebar_rename_expands_rail(&self) -> bool {
        icon_only(self.sidebar_width.get(), row_metrics::AVATAR)
            && self
                .renaming
                .as_ref()
                .is_some_and(|rename| rename.on_sidebar())
    }

    /// Expand the single-column icon rail back to the fitted resting width.
    fn expand_icon_rail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let max = self.sidebar_max_px(window, cx);
        let target = self
            .sidebar_ideal
            .get()
            .max(crate::ui::sidebar_width::COMFY)
            .min(max);
        if self.sidebar_motion_enabled() {
            *self.sidebar_width_spring.borrow_mut() = Some(WidthSpring::new(
                Instant::now(),
                self.sidebar_width.get(),
                target,
                0.,
                FIT_SPRING,
            ));
        } else {
            self.sidebar_width.set(target);
        }
        if cx.global::<Config>().sidebar_width != target {
            self.update_config(cx, |cfg| cfg.sidebar_width = target);
        }
        cx.notify();
    }

    /// Each row's `(title, directory, tooltip)`. Keep the directory visible
    /// independently of the title, including when the title falls back to it.
    pub(crate) fn sidebar_titles(
        &self,
        window: &Window,
        cx: &gpui::App,
    ) -> Vec<(String, Option<String>, Option<String>)> {
        // A remote pane's stated title names its machine before the path; a
        // local one's names the machine the window is already on, which a row
        // has no business repeating.
        let remote = crate::core::session::WorkspaceStore::all(cx)
            .get(self.workspace)
            .is_some_and(|workspace| workspace.is_remote());
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let view = tab.label_view(Some(window), cx).0;
                let fallback = t_fmt(L10nKey::TabUnnamedShell, &[("n", &((i + 1).to_string()))]);
                let cwd = view.cwd.clone().filter(|cwd| !cwd.trim().is_empty());
                let dir = cwd.as_deref().and_then(last_segment);
                let task = view
                    .task_title
                    .clone()
                    .filter(|title| !title.trim().is_empty());
                let name = view.name.clone().filter(|name| !name.trim().is_empty());
                // Someone's own name for the session, then what the agent says
                // it is doing, then what the program in it calls itself. The
                // directory is the floor: it is where the session runs, which
                // is true of every session and names none of them.
                let mut title = name
                    .or(task)
                    .or_else(|| stated_title(&view, remote))
                    .or_else(|| dir.clone())
                    .or_else(|| self.full_tab_label(tab, Some(window), cx))
                    .unwrap_or_else(|| fallback.clone());
                // While a tab-level box is open, print its draft here too.
                // The pane header reads the same value, so both names move
                // together on every keystroke and land together on commit.
                if let Some(draft) = self
                    .renaming
                    .as_ref()
                    .filter(|r| r.pane.is_none() && r.tab == tab.tree_id.get())
                    .map(|r| r.input.read(cx).value().to_string())
                {
                    title = draft;
                }
                // The second line names the project, not the whole path: the
                // full cwd stays on the tooltip and in search.
                let second = dir.clone();
                let tooltip = cwd.or_else(|| Some(title.clone()));
                (title, second, tooltip)
            })
            .collect()
    }

    pub(crate) fn tab_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let mut titles = self.sidebar_titles(window, cx);
        // Read once, up here: the rows below fold and fade against the same
        // keys, and a row filed under its project has nothing left to say on
        // its second line — the heading above it already names the directory.
        // A row outside a project group (pinned, ungrouped, or the flat list
        // with grouping off) keeps the line: there it is the only place the
        // directory is written.
        let keys: Rc<Vec<Option<GroupKey>>> = Rc::new(self.sidebar_group_keys(cx));
        for (row, key) in titles.iter_mut().zip(keys.iter()) {
            if key.as_ref().and_then(GroupKey::auto).is_some() {
                row.1 = None;
            }
        }
        // The width was sampled by [`Self::sidebar_width_tick`] before the
        // layout read it, so this render only reads.
        // The width stays where the config put it, or where the user last
        // dragged it. Titles only move the magnet's centre, never the rail.
        // The centre is recomputed when the visible titles or the window
        // change; while dragging it is frozen so it cannot move under the hand.
        let dragging = self.sidebar_dragging.get();
        let ideal = if dragging {
            self.sidebar_ideal.get()
        } else {
            let names: Vec<String> = titles.iter().map(|row| row.0.clone()).collect();
            self.measured_sidebar_ideal(window, cx, &names)
        };
        self.sidebar_ideal.set(ideal);
        // Widths are never recomputed from titles. A double-click asks for a
        // one-shot fit below; titles changing afterwards leave that width alone.
        // Where the active row was drawn last frame, in the list's own content
        // coordinates. The row canvases below write this map every frame;
        // reading it before they clear and rewrite it gives the pill its
        // target without asking where anything is halfway through a layout.
        // The Inbox and Recent pages are not a session. While one of them is
        // on screen, no row owns the selection: the pill and the selected ink
        // leave the list instead of staying on the tab the user came from.
        let active_row = if self.todo_open {
            None
        } else {
            self.active_session_row()
        };
        let query = self.sidebar_search.read(cx).value().trim().to_lowercase();
        // One predicate for the search: the rows it keeps, and whether the
        // selected row is one of them.
        let matches_query = |i: usize| {
            query.is_empty()
                || self
                    .tab_label(&self.tabs[i], i, Some(window), cx)
                    .to_lowercase()
                    .contains(&query)
                || self.tabs[i]
                    .leaf_title(Some(window), cx)
                    .to_lowercase()
                    .contains(&query)
                || titles[i]
                    .2
                    .as_deref()
                    .is_some_and(|path| path.to_lowercase().contains(&query))
                || self.tabs[i]
                    .git_status(Some(window), cx)
                    .is_some_and(|g| g.branch.to_lowercase().contains(&query))
        };
        // A row the search filters away is not drawn, so last frame's
        // rectangle in the map would leave the pill sitting over whichever
        // row moved up into its place.
        let active_top = active_row
            .filter(|(i, _)| matches_query(*i))
            .and_then(|(_, id)| self.sidebar_stable_tops.borrow().get(&id).copied());
        // The first frame the rail is drawn has no row rectangles yet, so no
        // pill. Once its row canvas has painted, it asks for the one more
        // frame that draws the pill — with motion off, nothing else would.
        let pill_wanted = active_row.is_some() && active_top.is_none();
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let show_badges = self.mod_hint_badges;
        let width = self.sidebar_px(window, cx);
        let icons_only = icon_only(width, row_metrics::AVATAR);
        let session_row_h = if icons_only {
            ICON_RAIL_TILE_H
        } else {
            ROW_HEIGHT_SESSION
        };
        let session_row_gap = if icons_only { ICON_RAIL_GAP } else { ROW_GAP };
        // Centre every 40px tile horizontally inside the single-column rail
        // (exact 8px inset at the 56px resting width).
        let icon_tile_inset = ((width - ICON_RAIL_TILE_W) / 2.).max(0.);
        // Row motion reads last frame's rectangles too, before the blanking:
        // a closed row's neighbours slide up from where they were drawn.
        let motion_on = badge_motion_enabled();
        // One pill for the whole list, crossing toward the selected row.
        let selection_pill = self.sidebar_selection.get().advance(
            active_row.map(|(_, id)| id),
            active_top,
            motion_on,
        );
        if selection_pill.moving() {
            window.request_animation_frame();
        }
        // Whether the pill has finished crossing. A row's ink and its card
        // wait for this: while the block is in flight nothing on the rail is
        // lit, so the only thing that reads as selected is the block itself.
        // Landing is the moment the selection appears.
        let pill_settled = !selection_pill.moving();
        self.sidebar_selection.set(selection_pill);
        if motion_on {
            let ids: Vec<_> = self.tabs.iter().map(|t| t.tree_id.get()).collect();
            let statuses: Vec<_> = self.tabs.iter().map(|t| t.agent_status(cx)).collect();
            let unread: Vec<_> = self.tabs.iter().map(|t| t.agent_unread_count(cx)).collect();
            // Whether the row draws a second line: a change here is the one
            // thing on the rail that fades on the motion clock rather than on
            // a rebuild.
            let second: Vec<_> = titles.iter().map(|row| row.1.is_some()).collect();
            self.sidebar_row_motion.observe(
                &ids,
                &statuses,
                &unread,
                &second,
                &self.sidebar_slots.borrow(),
                session_row_h + session_row_gap,
            );
            if self.sidebar_row_motion.running() {
                window.request_animation_frame();
            }
        }
        // Read here rather than at the group loop: the selection pill is
        // built before the groups, and a pill on a row that is unfolding or
        // whose group is folding has to fade and shrink with it. The group
        // area clips and fades the row; the pill sits outside it.
        let active_enter = motion_on
            .then(|| active_row.and_then(|(_, id)| self.sidebar_row_motion.enter(id)))
            .flatten()
            .unwrap_or(1.);
        let active_fold = match query.is_empty() {
            true => active_row
                .and_then(|(i, _)| keys.get(i).cloned().flatten())
                .and_then(|key| {
                    self.sidebar_group_fold
                        .get(&key)
                        .map(|(_, _, progress)| progress.get())
                })
                .unwrap_or(1.),
            // A search outranks a fold: the rows are drawn at full height.
            false => 1.,
        };
        let pill_share = (active_enter * active_fold).clamp(0., 1.);
        // Blanked here, written again from paint: a row filtered out by the
        // search — or hidden with its collapsed group — must leave no rectangle
        // behind for a pane to be dropped between.
        *self.sidebar_slots.borrow_mut() = vec![Bounds::default(); self.tabs.len()];
        self.sidebar_stable_tops.borrow_mut().clear();
        // Read before it is blanked: the rectangles a tab held over the
        // sidebar is measured against are the ones drawn last frame, the
        // same way a pane dropped here is. Blanked and written again below
        // so a group that folds or filters away stops accepting drops.
        let over_group = self.sidebar_regroup_target(window);
        // The row a drag picked up, by tab rather than by slot: the source
        // gives up its paint wherever it is drawn, including over another
        // group, where no group is previewing a place for it at all.
        let lifted_tab = reorder::dragged_sidebar_tab(&self.reorder);
        // Taken rather than read, for the same reason: last frame's divider is
        // what a drag is measured against, and the one drawn below replaces it.
        let divider_last = self.sidebar_divider.take();
        // Offered every frame the pointer is over a group, and cleared with
        // the rest of the drag's pending state on the frames it is not — so
        // letting go anywhere else drops on nothing.
        if let Some(target) = over_group {
            crate::ui::reorder::set_regroup(&self.reorder, target);
        }
        self.sidebar_group_slots.borrow_mut().clear();
        // Every group drops itself when its rows filter out, so a query that
        // matches nothing left the sidebar showing only its own search box.
        let mut any_rows = false;

        let mut list = v_flex()
            .id("tab-sidebar-list")
            // The selection pill is positioned against this list, in the
            // list's content coordinates, and scrolls with the rows.
            .relative()
            // A folder dragged in from Finder is pinned as a group of its own.
            .drag_over::<ExternalPaths>(|s, _, _, cx| s.bg(cx.theme().drag_border.opacity(0.06)))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                this.pin_dropped_folders(paths.paths(), cx)
            }))
            .track_scroll(&self.sidebar_scroll)
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .px(px(if icons_only {
                icon_tile_inset
            } else {
                row_metrics::LIST_PAD
            }))
            .pt(px(if icons_only { 2. } else { 4. }))
            .pb(px(8.))
            .gap(px(if icons_only { 6. } else { GROUP_GAP }));

        // The section heading names the whole stack and owns its two actions,
        // the way a grouped sidebar does: new group on the plus, the list's
        // own commands behind the ellipsis. Its text sits in the leading
        // column with the marks below it; the group names line up further in,
        // with the row titles.
        let caption_ink = cx.theme().muted_foreground;
        let section_button = |id: &'static str| {
            Button::new(id)
                .ghost()
                .xsmall()
                .w(px(row_metrics::STATUS))
                .h(px(20.))
                .px_0()
                .flex_none()
                .when(cfg!(test), |button| {
                    button.debug_selector(move || id.into())
                })
                .text_color(caption_ink.opacity(0.85))
        };
        // The default group's fold arrow: it folds the tabs that have no
        // group of their own, the rows this header sits over. It takes the
        // place the overflow menu used to keep — the same 20px trailing
        // slot as the add action beside it, and the same chevron the group
        // headers below draw, turned down while the list is open.
        let ungrouped_folded = self.sidebar_groups.is_folded(None);
        // When the ungrouped rows draw their own "Ungrouped" header, that
        // header's chevron already folds them. A second arrow up here would be
        // a duplicate control for the same rows, so the arrow is only drawn
        // when they have no header of their own.
        let ungrouped_has_header = keys.iter().flatten().any(|k| k.auto().is_some());
        // With every tab filed in a group there is no ungrouped row under this
        // header. Flipping the flag then decides only how the next such row is
        // born — folded, without anyone asking — so the header offers no fold
        // control until it actually has rows to fold.
        let ungrouped_has_rows = keys.iter().any(Option::is_none);
        let ungrouped_folds_here = !ungrouped_has_header && ungrouped_has_rows;
        let section_fold = {
            let fold_share: f32 = if ungrouped_folded { 0. } else { 1. };
            section_button("sidebar-section-fold")
                .icon(
                    Icon::new(IconName::ChevronRight)
                        .size(px(row_metrics::HEADER_ICON))
                        .rotate(radians(std::f32::consts::FRAC_PI_2 * fold_share)),
                )
                .on_click(cx.listener(|this, _, _window, cx| {
                    cx.stop_propagation();
                    this.toggle_sidebar_group(None, cx);
                }))
        };
        // The default group. This used to be a grey "EMMA" caption over the
        // whole list; it is now the list's own group, drawn like the group
        // headers below it — white ink, the same 30px beat, its name on the
        // rows' avatar axis (the list's pad plus a row's pad) — but with no
        // mark, and its trailing fold arrow where the group headers below
        // keep their chevron: it is where the tabs with no group of their
        // own live. Its two actions stay out of the way until the pointer is
        // over the header.
        let group_title_ink = if cx.theme().mode.is_dark() {
            gpui::white()
        } else {
            gpui::black()
        };
        let default_hover = SharedString::from("sidebar-default-group");
        let section_add = section_button("sidebar-section-add")
            .icon(Icon::empty().path("icons/plus.svg").size(px(12.)))
            .tooltip(t(L10nKey::AppMenuNewTab))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.new_tab(window, cx);
            }));
        list = list.when(!icons_only, |list| {
            list.child(
                h_flex()
                    .w_full()
                    .h(px(HEADER_HEIGHT))
                    // Pull the first section right under the default group header
                    // (3px = ROW_GAP instead of the list's 12px GROUP_GAP).
                    .mb(px(-(GROUP_GAP - ROW_GAP)))
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(4.))
                    .px(px(row_metrics::ROW_PAD))
                    .rounded(px(6.))
                    .group(default_hover.clone())
                    .id("sidebar-default-group")
                    .text_size(px(0.75 * window.rem_size().as_f32()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(group_title_ink)
                    .when(cfg!(test), |header| {
                        header.debug_selector(|| "sidebar-default-group".into())
                    })
                    // The header only folds rows while it is their header and
                    // has rows to fold. Once the ungrouped rows draw their own
                    // "Ungrouped" header (see `ungrouped_has_header`), a click
                    // here would flip a fold this row shows no state for, so
                    // the row stops being a control.
                    .when(ungrouped_folds_here, |header| {
                        header
                            .cursor_pointer()
                            .hover(|s| s.bg(gpui::rgb(sf.hover)))
                            .on_click(cx.listener(|this, _, _window, cx| {
                                this.toggle_sidebar_group(None, cx)
                            }))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(default_group_name()),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            // 4px, the rhythm the caption's two actions kept: the
                            // pair reads as one unit and each keeps its own 20px
                            // hit box.
                            .gap(px(4.))
                            .opacity(0.)
                            .group_hover(default_hover, |s| s.opacity(1.))
                            .child(section_add)
                            .when(ungrouped_folds_here, |trail| trail.child(section_fold)),
                    ),
            )
        });

        // The selected surface, drawn once for the whole list. Absolute in
        // the list's content coordinates, so it scrolls with the rows and the
        // list clips it; painting under every row means the outgoing and
        // incoming halves of a crossing always stack the same way.
        //
        // A drag that picked up the selected row takes the pill with it: the
        // row itself gives up its paint (`lifted_tab` below), and a fill left
        // standing in the list is the placeholder box the lift replaced.
        let pill_lifted = active_row.is_some_and(|(_, id)| lifted_tab == Some(id));
        if active_top.is_some() && !pill_lifted {
            let pill_inset = if icons_only {
                icon_tile_inset
            } else {
                row_metrics::LIST_PAD
            };
            list = list.child(
                div()
                    .absolute()
                    .left(px(pill_inset))
                    .right(px(pill_inset))
                    .top(px(selection_pill.y()))
                    .h(px(session_row_h * pill_share))
                    .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                    .bg(gpui::rgb(sf.selected))
                    .opacity(pill_share)
                    .when(cfg!(test), |d| {
                        d.debug_selector(|| "sidebar-selection-pill".into())
                    }),
            );
        }

        let groups = &self.sidebar_groups;
        let sections = sidebar_sections(&keys, groups);
        // A search outranks a fold. Typing something that matches a row inside
        // a folded group has to show that row — a box that says nothing
        // matches while the match sits behind a chevron is just lying.
        let folds_apply = query.is_empty();

        // ⌘N runs ActivateTabN, which goes through `activate_visual` — the
        // Nth row as the sidebar lays it out, not the Nth tab in `self.tabs`.
        // The badge has to be read off the same order or it names a chord that
        // opens a different tab, so take it from `visual_tab_order` rather than
        // flattening `sections` a second time here.
        let badge_pos: Vec<usize> = {
            let mut pos = vec![0usize; self.tabs.len()];
            for (n, i) in self.visual_tab_order(cx).into_iter().enumerate() {
                pos[i] = n;
            }
            pos
        };

        // The row shows an elided title and a branch; the filter used to read
        // only the elided title, so typing the branch you can see, or the part
        // of the path the row dropped, matched nothing. The label is built
        // here only when there is a query to match it against — the rows
        // themselves elide against measured width and no longer need it.
        // The directory is on the row — as its second line when something
        // names it, and in its tooltip either way — so typing where the
        // session runs finds it even when its title is a program's.
        let visible_by_section: Vec<Vec<usize>> = sections
            .iter()
            .map(|s| {
                s.tabs
                    .iter()
                    .copied()
                    .filter(|&i| self.tabs[i].subagent_of.is_none())
                    .filter(|&i| matches_query(i))
                    .collect()
            })
            .collect();

        let pointer = window.mouse_position();
        // The row text is measured against real glyphs before it is elided:
        // `text_sm` is 0.875rem and `text_xs` 0.75rem, resolved here so the
        // measurement and the render use the same sizes and family.
        let font = gpui::Font {
            family: cx.theme().font_family.clone(),
            features: Default::default(),
            fallbacks: None,
            weight: Default::default(),
            style: Default::default(),
        };
        // The active row renders its title at `FontWeight::MEDIUM`, which is
        // wider than the regular weight in any proportional face. Measuring
        // it as regular would let the one row the user is looking at overflow
        // into the truncation this is here to avoid.
        let title_font_active = gpui::Font {
            weight: FontWeight::MEDIUM,
            ..font.clone()
        };
        // The sidebar's own text scale, read here rather than at the bottom of
        // the render: the rows need it too, for the width the text takes off
        // their label.
        let sidebar_scale = cx.global::<Config>().sidebar_font_size
            / crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT;
        let rem = window.rem_size().as_f32();
        // Measure with the same interface scale used to paint the header.
        let header_size = 0.75 * rem;
        // The git lines and the group header paint with `tabular()` figures,
        // which set a `1` as wide as an `8`; measuring them proportionally
        // came out a few pixels short on counts like `+1565 −124`, and the
        // front-elided branch then lost its tail to CSS truncation as well.
        let meta_font = gpui::Font {
            features: tabular(),
            ..font.clone()
        };
        let header_font = gpui::Font {
            weight: FontWeight::MEDIUM,
            ..meta_font.clone()
        };
        // Diff counts share the branch's muted ink.
        let rail_fill: gpui::Hsla = gpui::rgb(sf.base).into();
        let count_ink = cx.theme().muted_foreground;
        // A pinned group is drawn with no tabs in it — it is kept, and the
        // row it grows says how to fill it — except while a search is
        // narrowing the list, where a group with nothing matching is noise.
        let rendered = |ix: &usize| {
            !visible_by_section[*ix].is_empty()
                || (query.is_empty() && sections[*ix].pinned().is_some())
        };
        // Pinned headers reorder among themselves, by hand; that order is the
        // workspace's and is written back whole when a drag lands.
        let pinned_slots: Vec<usize> = (0..sections.len())
            .filter(|&ix| sections[ix].pinned().is_some())
            .filter(rendered)
            .collect();
        let pinned_rects: Rc<RefCell<Vec<Bounds<Pixels>>>> =
            Rc::new(RefCell::new(vec![Bounds::default(); pinned_slots.len()]));
        let pinned_preview = reorder::preview(
            &self.reorder,
            &Surface::PinnedGroups,
            pinned_slots.len(),
            pointer,
        );
        let pinned_display: Vec<usize> = match &pinned_preview {
            Some(p) => {
                let all: Vec<GroupId> = groups.pinned.iter().map(|g| g.id).collect();
                let shown: Vec<GroupId> = pinned_slots
                    .iter()
                    .filter_map(|&ix| sections[ix].pinned())
                    .collect();
                if let Some(order) = reordered_pinned(&all, &shown, p.from, p.target) {
                    reorder::set_pending(&self.reorder, &Surface::PinnedGroups, order);
                }
                p.order.clone()
            }
            None => (0..pinned_slots.len()).collect(),
        };
        // Every auto group draws a header, and a header is what there is to
        // grab, so these are the slots the auto-group surface runs over.
        // Ungrouped is excluded: it is where the keyless tabs fall, and it
        // always sits last.
        let keyed_slots: Vec<usize> = (0..sections.len())
            .filter(|&ix| {
                sections[ix]
                    .key
                    .as_ref()
                    .is_some_and(|k| k.auto().is_some())
            })
            .filter(rendered)
            .collect();
        let keyed_groups = keyed_slots.len();
        let group_slots: Rc<RefCell<Vec<Bounds<Pixels>>>> =
            Rc::new(RefCell::new(vec![Bounds::default(); keyed_groups]));
        let group_preview = reorder::preview(
            &self.reorder,
            &Surface::SidebarGroups,
            keyed_groups,
            pointer,
        );
        let keyed_keys: Vec<AutoKey> = keyed_slots
            .iter()
            .filter_map(|&ix| sections[ix].key.as_ref()?.auto().cloned())
            .collect();
        let slot_display: Vec<usize> = match &group_preview {
            Some(p) => {
                if let (Some(from), Some(to)) = (keyed_keys.get(p.from), keyed_keys.get(p.target))
                    && let Some(order) = regrouped_order(&keys, from, to)
                {
                    reorder::set_pending(&self.reorder, &Surface::SidebarGroups, order);
                }
                p.order.clone()
            }
            None => (0..keyed_groups).collect(),
        };
        let mut blocks: Vec<(Option<HeaderSlot>, usize)> = pinned_display
            .into_iter()
            .map(|slot| (Some(HeaderSlot::Pinned(slot)), pinned_slots[slot]))
            .collect();
        let first_unpinned = blocks.len();
        blocks.extend(
            slot_display
                .into_iter()
                .map(|slot| (Some(HeaderSlot::Auto(slot)), keyed_slots[slot])),
        );
        blocks.extend(
            (0..sections.len())
                .filter(|&ix| sections[ix].key.is_none())
                .filter(rendered)
                .map(|ix| (None, ix)),
        );
        // The divider: kept groups above it, derived ones below. Drawn
        // whenever something is kept, and while an auto header is in the air
        // even when nothing is yet — carrying it above the divider is how it
        // gets pinned, so there has to be a divider to carry it above.
        let lifted_auto = reorder::dragged_auto_group(&self.reorder);
        let show_divider = !groups.pinned.is_empty() || lifted_auto.is_some();
        let pin_hover = lifted_auto.is_some()
            && divider_last.is_some_and(|d| pointer.y < d.origin.y + d.size.height);
        if pin_hover {
            reorder::set_pin(&self.reorder);
        }
        let divider_lit = pin_hover || over_group == Some(reorder::Regroup::ToAuto);
        let divider_zone = groups.pinned.is_empty();
        let mut divider_drawn = false;
        let workspace_is_local = !crate::core::session::WorkspaceStore::all(cx)
            .get(self.workspace)
            .is_some_and(|w| w.is_remote());

        // A reveal whose row is not drawn this frame (folded away, or the tab
        // gone) is dropped, so it cannot fire when the row turns up later.
        let reveal = self.sidebar_reveal.get();
        let mut reveal_drawn = false;
        for (n, (group_slot, group_ix)) in blocks.into_iter().enumerate() {
            if n == first_unpinned && show_divider {
                list = list.child(self.sidebar_divider(divider_lit, divider_zone, cx));
                divider_drawn = true;
            }
            let section = &sections[group_ix];
            let group_key = section.key.clone();
            // Only a group with a header to click can be folded. The
            // ungrouped list is the exception: when it draws no header of its
            // own, the default group's header above it carries the fold
            // arrow, so that arrow is what folds these rows. On the rail there
            // is no header and no arrow, so the ungrouped rows never stay
            // folded away out of reach.
            let headerless_foldable = !icons_only && group_key.is_none();
            let folded = (section.name.is_some() || headerless_foldable)
                && folds_apply
                && groups.is_folded(group_key.as_ref());
            let mut rows: Vec<ContextMenu<Stateful<Div>>> = Vec::new();
            // Each row's subagent rows, in step with `rows`, and the height
            // they add to the group's box this frame.
            let mut sub_blocks: Vec<Option<AnyElement>> = Vec::new();
            let mut sub_height = 0.;
            // The header keeps counting every row the group has; folding only
            // stops them being drawn. Nothing downstream then registers a
            // rectangle for them, which is what keeps a pane from being
            // dropped into a group that is shut.
            //
            // No exception for the active tab. A fold that leaves one row
            // hanging under a shut chevron, with the header counting rows
            // that are not there, reads as a list that failed to load. The
            // cost is that ⌘T inside a folded group — `spawn_group` seeds
            // the new tab with the group it came from — puts the new tab
            // behind the chevron: the pane area shows the fresh shell and the
            // header count goes up, but the row waits for the group to open.
            let row_count = visible_by_section[group_ix].len();
            // Where the fold stands, read off the state the toggle left behind.
            // A group that has never been folded over has no entry and simply
            // sits at its end state — no animation, no wrapper.
            let fold_anim = group_key
                .as_ref()
                .and_then(|k| self.sidebar_group_fold.get(k))
                .cloned();
            let (fold_gen, fold_from, fold_progress) = match &fold_anim {
                Some((generation, from, progress)) => (*generation, *from, Some(progress.clone())),
                None => (0, 0., None),
            };
            let fold_target: f32 = match folded {
                true => 0.,
                false => 1.,
            };
            let fold_share = match &fold_progress {
                Some(progress) => progress.get(),
                None => fold_target,
            };
            // Mid-fold the rows are still there, being clipped away under the
            // header; only once the clip has closed are they dropped, which is
            // what stops a shut group from registering row rectangles a pane
            // could be dropped into.
            let folding = fold_progress.is_some() && (fold_share - fold_target).abs() > 0.002;
            let rows_drawn = !folded || folding;
            let visible: Vec<usize> = match rows_drawn {
                true => visible_by_section[group_ix].clone(),
                false => Vec::new(),
            };
            let visible_tabs: Vec<usize> = visible.clone();
            let row_slots: Rc<RefCell<Vec<Bounds<Pixels>>>> =
                Rc::new(RefCell::new(vec![Bounds::default(); visible.len()]));
            // A drag held over another group is asking about that group, not
            // about a place in this one: the rows settle back where they were
            // and the group under the pointer says it will take the tab. Two
            // answers at once read as neither.
            let row_preview = match over_group {
                Some(_) => None,
                None => reorder::preview(
                    &self.reorder,
                    &Surface::SidebarRows(group_key.clone()),
                    visible.len(),
                    pointer,
                ),
            };
            // With no preview the rows are drawn back in their resting order,
            // and `settle` hands over how far each is still drawn from it —
            // so the way home is a spring, not a jump — while moving the
            // baseline the next preview measures from with it. A preview that
            // came back against the slot the drag had reached before the
            // pause would otherwise jump by the crossing it never drew.
            let settling = match &row_preview {
                Some(_) => None,
                None => reorder::settle(
                    &self.reorder,
                    &Surface::SidebarRows(group_key.clone()),
                    visible.len(),
                ),
            };
            // A group whose rows all sit on the same branch with the same
            // diff still suppresses the line under every row. The header no
            // longer shows it; the group menu opens it instead.
            // Four copies of `pr-818 +94 −26` under one heading describe the
            // repo, not the tabs, and being the only coloured text in the
            // column they were also the loudest thing in it. Read off every
            // row the group counts rather than the ones it draws, so a folded
            // group still names its branch.
            //
            // A lone row is no exception. Its branch describes the same repo
            // the heading above it names, and leaving it down there gave a
            // one-tab group a shape no other group in the column has: a
            // bare heading over a two-line row. It lifts like any other.
            let shared_git: Option<SharedGit> = section.name.as_ref().and_then(|_| {
                let rows = &visible_by_section[group_ix];
                if rows.is_empty() {
                    return None;
                }
                // Only rows that *have* a status get a vote. A tab that was
                // just opened has none until its shell reports a directory
                // and the poll comes back; counting it as a disagreement
                // pulled the branch off the header and grew a branch line
                // under every sibling for the half second it took, then
                // folded them all back — the column jumped twice for every
                // ⌘T. Unknown is not different; it is not yet known.
                let mut known = rows
                    .iter()
                    .filter_map(|&i| Some((i, self.tabs[i].git_status(Some(window), cx)?)));
                let (first, status) = known.next()?;
                let same = known.all(|(_, other)| other == status);
                same.then(|| SharedGit {
                    click: git_click(&self.tabs[first], window, cx),
                    rows: rows.clone(),
                })
            });
            for (slot, i) in visible.into_iter().enumerate() {
                let badge_pos = badge_pos[i];
                let tab = &self.tabs[i];
                reveal_drawn |= reveal == Some(tab.tree_id.get());
                let asleep = tab.is_asleep();
                let agent_status = tab.agent_status(cx);
                let agent_unread = tab.agent_unread_count(cx);
                // The inline close confirmation belongs to this row only, so it
                // is looked up per row: the state itself lives on the app,
                // because a click that closes a tab may rebuild the list.
                let close_confirm = self
                    .sidebar_close_confirm
                    .as_ref()
                    .filter(|confirm| confirm.tab == tab.tree_id.get());
                let git_cwd = git_click(tab, window, cx);
                // The leading slot draws the session's panes as a card stack;
                // the front card is the pane in hand.
                let pane_faces = self.tab_pane_faces(i, window, cx);
                // Double-clicking a row whose pane in hand has subagents opens
                // them under it instead of renaming.
                let front_face = pane_faces.first();
                let has_subs = front_face.is_some_and(|face| face.subagents);
                let sub_count = front_face.map(|face| face.subagent_count).unwrap_or(0);
                let sub_running = front_face.is_some_and(|face| face.subagent_running);
                let sub_state =
                    crate::ui::sidebar_panes::sub_rows_state(tab.tree_id.get(), window, cx);
                let sub_open = sub_state.clone();
                let sub_pill_state = sub_state.clone();
                let badge_extra = if show_badges && badge_pos < 9 {
                    row_metrics::BADGE + row_metrics::GAP
                } else {
                    0.
                };
                let zoomed = self.tab_is_zoomed(i);
                let zoom_extra = if zoomed {
                    row_metrics::ZOOM + row_metrics::GAP
                } else {
                    0.
                };
                // The sleep mark takes the zoom mark's size; a sleeping tab
                // has no panes on screen to zoom, so the two never share a row.
                let zoom_extra = if asleep {
                    zoom_extra + row_metrics::ZOOM + row_metrics::GAP
                } else {
                    zoom_extra
                };
                // Status rides at the row's trailing end, where the badge
                // would be; the badge wins while the modifier is held.
                let row_id = tab.tree_id.get();
                // Viewing a child terminal keeps the parent's row lit: the
                // child has no row of its own, and an unlit parent would read
                // as though nothing in the session were selected.
                let is_active = active_row.is_some_and(|(owner, _)| owner == i);
                // Wearing the selected ink is a separate thing from being the
                // selected tab: a row only puts it on once the pill has come
                // to rest on it.
                let row_selected = is_active && pill_settled;
                let motion = self.sidebar_row_motion.clone();
                // The mark's arrival rides the rail's one spring: it slides the
                // last few pixels out of the row and grows from 0.55 to full on
                // the same sticky clock. `None` once it has landed.
                let arriving = motion_on.then(|| motion.appearing(row_id)).flatten();
                let dot_scale = arriving.map(|t| 0.55 + 0.45 * sticky(t)).unwrap_or(1.);
                let status_dot = match show_badges && badge_pos < 9 || close_confirm.is_some() {
                    true => None,
                    false => self.row_status_dot(
                        agent_status,
                        agent_unread,
                        rail_fill,
                        dot_scale,
                        false,
                        true,
                        // The rail's rows end every trailing mark on the same
                        // 12px inset its brand cards start from.
                        true,
                        cx,
                    ),
                }
                // A changed status fades in rather than snapping over the last.
                .map(|dot| {
                    let fade = motion_on.then(|| motion.status(row_id)).flatten();
                    let (opacity, slide) = match arriving {
                        // The spring front-loads the fade, so the mark is
                        // readable while its size is still settling.
                        Some(t) => {
                            let s = sticky(t);
                            ((s * 1.2).min(1.), 1. - s)
                        }
                        None => (fade.unwrap_or(1.), 0.),
                    };
                    let dot = div()
                        // The close glyph replaces this mark without an opaque
                        // backing. Crossfade the mark itself to keep them apart.
                        .map(|dot| match motion_on {
                            true => dot.opacity(1. - motion.close(row_id)),
                            false => dot
                                .group_hover(SharedString::from(format!("tab-row-{i}")), |s| {
                                    s.opacity(0.)
                                }),
                        })
                        .flex_shrink_0()
                        .w(px(row_metrics::STATUS))
                        .flex()
                        .items_center()
                        // The mark sits 15px in from the rail's inner edge:
                        // the 20px column ends at 12px, and three pixels of
                        // trailing padding give the small dot more air than
                        // the 22px brand card needs on the other side.
                        .pr(px(3.))
                        .justify_end()
                        .when(cfg!(test), |slot| {
                            slot.debug_selector(move || format!("sidebar-status-{i}").into())
                        })
                        .child(
                            // The mark itself, so a test can compare the row's
                            // two insets without knowing the mark's width.
                            div()
                                .flex_shrink_0()
                                .when(cfg!(test), |mark| {
                                    mark.debug_selector(move || {
                                        format!("sidebar-status-dot-{i}").into()
                                    })
                                })
                                .child(dot),
                        );
                    match (arriving, fade) {
                        (None, None) => dot.into_any_element(),
                        _ => div()
                            .flex_none()
                            .relative()
                            // From inside the row, as the reference badge comes
                            // out of its trigger.
                            .left(px(-3. * slide))
                            .top(px(5. * slide))
                            .opacity(opacity)
                            .child(dot)
                            .into_any_element(),
                    }
                });
                let hover_wash = (motion_on && !is_active)
                    .then(|| motion.hover(row_id))
                    .flatten();
                // Reduced motion draws hover and press as plain styles on the
                // row; the stack's ring is painted, so it has to be told the
                // same state or it stays cut out of the resting surface.
                let static_hover = !motion_on && !is_active && motion.is_hovered(row_id);
                let static_press = !motion_on && motion.is_pressed(row_id);
                // The button is down on this row: the row squishes before the
                // release acts, on every row including the selected one.
                let press = motion_on.then(|| motion.press(row_id)).flatten();
                let close_reveal = match motion_on {
                    true => motion.close(row_id),
                    false => 0.,
                };
                let entering = motion_on.then(|| motion.enter(row_id)).flatten();
                let sliding = motion_on.then(|| motion.slide(row_id)).flatten();
                let waiting = agent_status == Some(crate::core::cli_agent::AgentStatus::Waiting);
                let waiting_ink: gpui::Hsla = gpui::rgb(
                    cx.global::<crate::ui::presets::ActiveFills>()
                        .sidebar_waiting,
                )
                .into();
                // The row surface as it is drawn this frame: the stack's
                // cards wear it as a ring, so they are cut out of the row
                // rather than faded over it. The wash is an overlay at partial
                // opacity, so the ring is blended to match. The ring turns
                // with the cards and so cannot read the row's group state;
                // without motion the resting surface stands in, close enough
                // that the hairline disappears.
                let dark_rail = crate::ui::presets::surface_is_dark(rail_fill);
                let waiting_rgb = crate::terminal::palette::hsla_to_rgb(waiting_ink);
                let waiting_fill = (u32::from(waiting_rgb.r) << 16)
                    | (u32::from(waiting_rgb.g) << 8)
                    | u32::from(waiting_rgb.b);
                let waiting_base = if waiting && !is_active {
                    crate::ui::presets::mix(sf.base, waiting_fill, 0.07)
                } else {
                    sf.base
                };
                let stack_fill = if row_selected {
                    sf.selected
                } else {
                    // With motion on, the wash is a solid hover colour laid
                    // over the waiting tint at `a`; without it the row's own
                    // hover background sits under the waiting wash.
                    match hover_wash {
                        Some(a) => crate::ui::presets::mix(waiting_base, sf.hover, a),
                        None if static_hover => match waiting {
                            true => crate::ui::presets::mix(sf.hover, waiting_fill, 0.07),
                            false => sf.hover,
                        },
                        None => waiting_base,
                    }
                };
                // The cards wear the pressed surface too, so the ring does not
                // stay on the resting colour while the row under it squishes.
                let pressed_ink = if waiting && !is_active {
                    crate::ui::presets::mix(sf.pressed, waiting_fill, 0.07)
                } else {
                    sf.pressed
                };
                let stack_fill = match press {
                    Some(p) => crate::ui::presets::mix(stack_fill, pressed_ink, p),
                    None if static_press => pressed_ink,
                    None => stack_fill,
                };
                let stack_surface = crate::ui::sidebar_panes::StackSurface {
                    fill: stack_fill,
                    group: SharedString::from(format!("tab-row-{i}")),
                    hover: (!motion_on && !is_active).then_some(if waiting && !is_active {
                        crate::ui::presets::mix(sf.hover, waiting_fill, 0.07)
                    } else {
                        sf.hover
                    }),
                    // With motion on, the wash's own pressed state paints over
                    // the waiting tint at full opacity; without it the tint
                    // sits under the row's pressed background.
                    pressed: (!is_active).then_some(if !motion_on && waiting {
                        crate::ui::presets::mix(sf.pressed, waiting_fill, 0.07)
                    } else {
                        sf.pressed
                    }),
                    chip: match dark_rail {
                        true => crate::ui::presets::mix(sf.base, 0xFFFFFF, 0.10),
                        false => crate::ui::presets::mix(sf.base, 0x000000, 0.07),
                    },
                    badge_ink: sf.text_selected,
                    dark: dark_rail,
                };
                let status_extra = match status_dot.is_some() {
                    true => row_metrics::STATUS + row_metrics::GAP,
                    false => 0.,
                };
                // Elision is measured against this budget so the label and
                // branch never wrap or overflow into CSS truncation.
                let label_avail =
                    (row_metrics::text_budget(width) - badge_extra - zoom_extra - status_extra)
                        .max(48.);
                let title_size = 0.78125 * rem;
                let meta_size = META_REM * rem;
                let title_font = if row_selected {
                    &title_font_active
                } else {
                    &font
                };
                let (row_title, second, _) = &titles[i];
                let title_text = SharedString::from(row_title.clone());
                let _ = match shared_git.is_some() {
                    true => None,
                    false => tab.git_status(Some(window), cx),
                }
                .map(|g| {
                    let mut line = h_flex()
                        .id(("sidebar-git", i))
                        .w_full()
                        .items_center()
                        .gap_1p5()
                        .text_size(px(meta_size))
                        .text_color(cx.theme().muted_foreground)
                        .font_features(tabular());
                    let counts_w = counts_width(&window.text_system(), &meta_font, meta_size, &g);
                    // Branch: keep both ends, so the identifying tail survives
                    // a narrow sidebar the way the header's does.
                    let branch_avail = (label_avail - counts_w).max(0.);
                    let shown = elide_keep_edges(
                        &window.text_system(),
                        &meta_font,
                        meta_size,
                        &g.branch,
                        branch_avail,
                    );
                    line = line.child(div().flex_1().min_w_0().truncate().child(shown));
                    if g.added > 0 || g.removed > 0 {
                        let mut counts = h_flex()
                            .id(("sidebar-diff", i))
                            .flex_shrink_0()
                            .items_center()
                            .gap_1p5()
                            .when_some(git_cwd, |counts, (host, cwd)| {
                                // A click target inside a click target: the row
                                // highlights as a whole, which says nothing
                                // about the counts being their own button. The
                                // underline the SFTP breadcrumb uses for
                                // clickable text says where this one starts.
                                counts
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            // Swallowing the press also swallows the
                                            // row's click, the only thing that
                                            // activates a tab — so this row has to
                                            // activate itself, or the overlay lands
                                            // in whichever tab was already on
                                            // screen, carrying this row's repo (#706).
                                            this.activate(i, window, cx);
                                            this.toggle_diff_overlay(host, cwd.clone(), window, cx);
                                        }),
                                    )
                            });
                        if g.added > 0 {
                            counts = counts
                                .child(div().text_color(count_ink).child(format!("+{}", g.added)));
                        }
                        if g.removed > 0 {
                            counts = counts.child(
                                div().text_color(count_ink).child(format!("−{}", g.removed)),
                            );
                        }
                        line = line.child(counts);
                    }
                    line
                });
                let shown_title = elide_label(
                    &window.text_system(),
                    title_font,
                    title_size,
                    &title_text,
                    label_avail,
                );
                let rename_input = self
                    .renaming
                    .as_ref()
                    .filter(|r| r.on_sidebar() && r.tab == tab.tree_id.get())
                    .map(|r| r.input.clone());
                let rename_input_is_idle = rename_input.is_none();

                // The double-click handler is a `move` closure; give it its own
                // prefill instead of moving the row title the drag card needs.
                let rename_prefill = title_text.to_string();

                // One row height per mode (`46px` in the full rail, `36px` in
                // the single-column icon rail). A row that gains its name draws
                // the directory under the title and fades it in, without moving
                // anything else in the list.
                let row_h = session_row_h;
                let second_ink = motion_on
                    .then(|| motion.second_line(tab.tree_id.get()))
                    .flatten()
                    .unwrap_or(1.);
                let label_region = match rename_input {
                    Some(input) => div()
                        .id(("sidebar-rename", i))
                        .when(cfg!(test), |d| {
                            d.debug_selector(move || format!("sidebar-rename-{i}").into())
                        })
                        .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                            if event.keystroke.key == "escape" {
                                cx.stop_propagation();
                                this.renaming = None;
                                this.focus_active(window, cx);
                                cx.notify();
                            }
                        }))
                        .flex_1()
                        .min_w_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // The row switches tabs on the *release* now, so
                        // holding the press back is no longer enough: a click
                        // landing in the field would reach the row behind it
                        // and switch away from the name being typed, taking
                        // the focus with it.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        // No inset of its own: the label it replaces starts
                        // flush, and the field's 12px padding jumped the name
                        // sideways the moment rename began.
                        .child(
                            v_flex()
                                .w_full()
                                .min_w_0()
                                .justify_center()
                                .gap(px(2.))
                                .child(
                                    h_flex().w_full().items_center().child(
                                        Input::new(&input)
                                            .appearance(false)
                                            .px_0()
                                            .flex_1()
                                            .min_w_0(),
                                    ),
                                )
                                .when_some(second.clone(), |col, dir| {
                                    col.child(second_line(dir, cx))
                                }),
                        )
                        .into_any_element(),
                    None => v_flex()
                        .id(("sidebar-label", i))
                        .flex_1()
                        .min_w_0()
                        .justify_center()
                        // The row itself switches tabs on release; only a
                        // second click on its name opens the name here, so a
                        // plain click keeps selecting the session.
                        .when(cfg!(test), |d| {
                            d.debug_selector(move || format!("sidebar-label-{i}").into())
                        })
                        .on_click(cx.listener(move |this, ev: &gpui::ClickEvent, window, cx| {
                            if matches!(ev, gpui::ClickEvent::Mouse(e) if e.down.click_count >= 2) {
                                // Let this click keep bubbling to the row: the
                                // row's own handler is what releases the press
                                // it armed on mouse-down. Stopping here left
                                // the row squished after a rename started.
                                this.activate(i, window, cx);
                                if has_subs {
                                    sub_state.update(cx, |rows, cx| {
                                        rows.toggle(std::time::Instant::now());
                                        cx.notify();
                                    });
                                    return;
                                }
                                this.start_rename_on(
                                    i,
                                    RenameSurface::Sidebar,
                                    rename_prefill.clone(),
                                    window,
                                    cx,
                                );
                            }
                        }))
                        .child(
                            v_flex()
                                .w_full()
                                .min_w_0()
                                .justify_center()
                                .gap(px(2.))
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap(px(5.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_sm()
                                                .line_height(px(17.))
                                                .when(row_selected, |d| {
                                                    d.font_weight(FontWeight::MEDIUM)
                                                })
                                                .child(shown_title),
                                        )
                                        .when(has_subs, |line| {
                                            let pill_bg =
                                                cx.theme().foreground.opacity(if cx.theme().is_dark() {
                                                    0.075
                                                } else {
                                                    0.06
                                                });
                                            let pill_edge =
                                                cx.theme().foreground.opacity(if cx.theme().is_dark() {
                                                    0.11
                                                } else {
                                                    0.10
                                                });
                                            let accent: gpui::Hsla = gpui::rgb(
                                                cx.global::<crate::ui::presets::ActiveFills>()
                                                    .sidebar_working,
                                            )
                                            .into();
                                            let sub_pill_toggle = sub_pill_state.clone();
                                            let count_txt = if sub_count > 0 {
                                                format!("↳ {sub_count}")
                                            } else {
                                                "↳".to_string()
                                            };
                                            line.child(
                                                h_flex()
                                                    .id(SharedString::from(format!(
                                                        "stack-sub-{row_id}"
                                                    )))
                                                    .when(cfg!(test), |pill| {
                                                        pill.debug_selector(move || {
                                                            format!("pane-trigger-sub-{row_id}")
                                                                .into()
                                                        })
                                                    })
                                                    .flex_shrink_0()
                                                    .h(px(16.))
                                                    .px(px(5.))
                                                    .gap(px(3.))
                                                    .items_center()
                                                    .rounded_full()
                                                    .bg(pill_bg)
                                                    .border_1()
                                                    .border_color(pill_edge)
                                                    .text_size(px(10.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(cx.theme().muted_foreground)
                                                    .cursor_pointer()
                                                    .hover(move |s| {
                                                        s.bg(accent.opacity(0.16))
                                                            .border_color(accent.opacity(0.4))
                                                            .text_color(accent)
                                                    })
                                                    .when(sub_running, |pill| {
                                                        pill.child(
                                                            div()
                                                                .size(px(4.5))
                                                                .rounded_full()
                                                                .bg(accent),
                                                        )
                                                    })
                                                    .child(count_txt)
                                                    .on_mouse_down(
                                                        MouseButton::Left,
                                                        |_, _, cx| cx.stop_propagation(),
                                                    )
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            cx.stop_propagation();
                                                            this.activate(i, window, cx);
                                                            sub_pill_toggle.update(cx, |rows, cx| {
                                                                rows.toggle(std::time::Instant::now());
                                                                cx.notify();
                                                            });
                                                        },
                                                    )),
                                            )
                                        }),
                                )
                                .when_some(second.clone(), |col, dir| {
                                    col.child(second_line(dir, cx).opacity(second_ink))
                                }),
                        )
                        .into_any_element(),
                };

                let drag_state = self.reorder.clone();
                let drag_slots = row_slots.clone();
                let drag_group = group_key.clone();
                let drag_motion = motion.clone();
                let drag_id = tab.tree_id.get();
                // What the row carries when it lifts, read here so the card
                // under the pointer is the row as it was picked up rather than
                // a second, different thing built at drag time.
                let drag_card = DragCard {
                    title: SharedString::from(title_text.to_string()),
                    subtitle: second.clone().map(SharedString::from),
                    agent: pane_faces.first().and_then(|face| face.agent),
                    status: agent_status,
                    active: is_active,
                    // The rectangle the row canvas wrote last frame: the card
                    // is exactly as wide as the row it came from. The first
                    // frame has none; the fallback keeps a quick drag from
                    // lifting a zero-width card.
                    width: row_slots
                        .borrow()
                        .get(slot)
                        .map(|bounds| bounds.size.width.as_f32())
                        .filter(|width| *width > 1.)
                        .unwrap_or_else(|| (self.sidebar_px(window, cx) - 16.).max(120.)),
                    height: row_h,
                };
                // Where this row is still drawn from its place, while a drag
                // reorders the column: the crossing is handed to the motion
                // clock here, so the row travels in on the rail's spring
                // instead of jumping a slot the frame the order changed.
                //
                // The preview ending is not the animation ending. A row that
                // was still travelling when the drag was let go — or when the
                // pointer left for another group — keeps being drawn from its
                // shift until the spring lands it, and `settling` feeds the
                // place it was drawn at back in so the first frame without a
                // preview does not snap it home.
                let shift = if motion_on {
                    if let Some(delta) = row_preview
                        .as_ref()
                        .and_then(|p| p.offsets.get(slot))
                        .or_else(|| settling.as_ref().and_then(|s| s.get(slot)))
                    {
                        motion.shift(row_id, delta.as_f32());
                    }
                    motion.shifted(row_id)
                } else {
                    None
                };

                // What only the frame holding the drag knows: how far the
                // card is drawn from the slot it will take. The landing frame
                // starts the row from there, so it slides out from under the
                // pointer instead of appearing where the slot already is.
                if lifted_tab == Some(row_id)
                    && let Some(p) = &row_preview
                {
                    self.sidebar_release.set(Some((row_id, p.held.as_f32())));
                }

                let row = h_flex()
                    // Anchor the pill, hover wash and measurement canvas to
                    // this row, not the containing session group.
                    .relative()
                    .id(("tab-row", i))
                    .when(cfg!(test), |row| {
                        row.debug_selector(move || format!("sidebar-row-{i}").into())
                    })
                    // What a screen reader announces and presses: the full
                    // title, not the elided one drawn.
                    .role(gpui::Role::Tab)
                    .aria_label(SharedString::from(title_text.to_string()))
                    .aria_selected(is_active)
                    .group(SharedString::from(format!("tab-row-{i}")))
                    .cursor_pointer()
                    // Every row is draggable from the press. gpui starts the
                    // drag only after the pointer has left a 2px slop, so a
                    // click still selects and a swipe still scrolls; what used
                    // to gate this behind a 300ms hold missed a quick drag
                    // entirely, because no listener existed until the timer
                    // landed.
                    .on_drag(DragTab::lifted(drag_card), {
                        let state = drag_state.clone();
                        let slots = drag_slots.clone();
                        let group_key = drag_group.clone();
                        let motion = drag_motion.clone();
                        let id = drag_id;
                        move |drag, grab, _window, cx| {
                            // Picking the row up ends the press; the drag
                            // is the gesture now.
                            motion.set_pressed(id, false);
                            motion.disarm();
                            cx.stop_propagation();
                            *state.borrow_mut() = Some(
                                Reorder::new(
                                    Surface::SidebarRows(group_key.clone()),
                                    slot,
                                    slots.borrow().clone(),
                                    Axis::Vertical,
                                    px(session_row_gap),
                                    grab,
                                )
                                .of_tab(id),
                            );
                            cx.new(|_| drag.clone())
                        }
                    })
                    .w_full()
                    .h(px(row_h))
                    // A new row unfolds; rows below a closed one slide up into
                    // its place instead of jumping there.
                    .when_some(entering, |s, p| {
                        s.h(px(row_h * p)).opacity(p).overflow_hidden()
                    })
                    .when_some(sliding, |s, dy| s.top(px(dy)))
                    // The row a drag has just crossed: drawn where it was, on
                    // its way to where it now belongs.
                    .when_some(shift, |s, dy| s.top(px(dy)))
                    .on_hover({
                        let motion = motion.clone();
                        let preview = self.sidebar_preview.clone();
                        move |hovered, window, cx| {
                            motion.set_hover(row_id, *hovered);
                            if !*hovered {
                                preview.leave_row(row_id, window, cx);
                            }
                            window.refresh();
                        }
                    })
                    .when(!folded && rename_input_is_idle, |row| {
                        let preview = self.sidebar_preview.clone();
                        let slots = self.sidebar_slots.clone();
                        row.on_mouse_move(move |event, window, cx| {
                            // A click or key can reset the preview without
                            // changing GPUI's cached hover edge for this row.
                            if event.pressed_button.is_none()
                                && window.is_window_active()
                                && !cx.has_active_drag()
                                && let Some(anchor) = slots.borrow().get(i).copied().filter(|row| {
                                    row.size.width > px(0.) && row.size.height > px(0.)
                                })
                            {
                                preview.enter_row(row_id, anchor, window, cx);
                            }
                        })
                    })
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap(px(row_metrics::GAP))
                    .px(px(if icons_only { 0. } else { row_metrics::ROW_PAD }))
                    .when(icons_only, |row| row.justify_center().gap_0())
                    .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                    // A row waiting on the user wears a still, faint wash under
                    // the selected pill. It used to breathe the whole row at up
                    // to 32%, and two or three waiting agents made the rail
                    // flash; the accent bar and the dot's ring carry the alert.
                    .when(waiting && !is_active, |s| {
                        s.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                                .bg(waiting_ink.opacity(0.07)),
                        )
                    })
                    // The selected surface is drawn once for the whole list,
                    // above; a row only wears its selected ink.
                    .when(row_selected, |s| s.text_color(gpui::rgb(sf.text_selected)))
                    .when(!row_selected, |s| {
                        s.text_color(gpui::rgb(sf.text_resting))
                            // With motion on the wash fades in and out (below);
                            // without it the plain hover style stands in.
                            .when(!motion_on, |s| s.hover(|s| s.bg(gpui::rgb(sf.hover))))
                    })
                    // Without motion the press is a style, on any row; with it
                    // the press layer below owns the whole gesture.
                    .when(!motion_on, |s| s.active(|s| s.bg(gpui::rgb(sf.pressed))))
                    .when_some(hover_wash, |s, a| {
                        s.child(
                            div()
                                .id(("sidebar-hover-wash", i))
                                .absolute()
                                .inset_0()
                                .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                                .bg(gpui::rgb(sf.hover))
                                .opacity(a),
                        )
                    })
                    .when(asleep, |s| s.opacity(0.6))
                    // The press answers on the cards alone (the stack fill a
                    // few lines up), not with a surface over the row: a wash
                    // under the finger looked like the row had already been
                    // selected, and the pill only caught up afterwards.
                    //
                    // The waiting accent: a short bar on the leading edge, above
                    // the pill so a selected waiting row still shows it.
                    .when(waiting, |s| {
                        let bar_h = if icons_only { 16. } else { 18. };
                        s.child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px((row_h - bar_h) / 2.))
                                .w(px(3.))
                                .h(px(bar_h))
                                .rounded_r(px(2.))
                                .bg(waiting_ink),
                        )
                    })
                    // The row stays where it was so the list does not reflow
                    // under the card, but it gives up its paint: the card
                    // under the pointer is the row now, and a faded second
                    // copy of it is exactly what the lift replaced. By tab,
                    // not by the preview's `from` slot: over another group
                    // there is no preview, and the source would show twice —
                    // once in the air, once back in its old place.
                    .when(lifted_tab == Some(row_id), |s| s.opacity(0.))
                    .child(
                        canvas(
                            {
                                let slots = row_slots.clone();
                                // The row by tab as well as by slot: reordering
                                // reads the slots of one group, a pane dropped
                                // on the sidebar reads every row there is.
                                let by_tab = self.sidebar_slots.clone();
                                // Where this row sits in the list's content
                                // coordinates — the space the selection pill
                                // is positioned in. The scroll offset is
                                // removed here, with the view top read in the
                                // same frame, so a scrolled list keeps the
                                // pill on its row.
                                let stable = self.sidebar_stable_tops.clone();
                                let preview = self.sidebar_preview.clone();
                                let reveal = self.sidebar_reveal.clone();
                                let scroll = self.sidebar_scroll.clone();
                                let id = tab.tree_id.get();
                                let pill_wanted = pill_wanted
                                    && active_row.is_some_and(|(_, active_id)| active_id == id);
                                // The header sits directly above a group's
                                // first row, one gap away.
                                let lead = match slot == 0 && section.name.is_some() {
                                    true => px(if icons_only {
                                        ICON_RAIL_GROUP_H + ICON_RAIL_GAP
                                    } else {
                                        HEADER_HEIGHT + ROW_GAP
                                    }),
                                    false => px(0.),
                                };
                                move |bounds, window, _cx| {
                                    // A row that is still travelling is drawn a
                                    // stride from where it belongs. Reordering
                                    // reads the places rows *belong*: measured
                                    // off the drawn place, the crossing that
                                    // just moved a row would be measured from
                                    // where it was moved to, and the drag would
                                    // chase its own animation. The shift the row
                                    // carries is taken back out here.
                                    if let Some(s) = slots.borrow_mut().get_mut(slot) {
                                        *s = match shift {
                                            Some(dy) => gpui::Bounds {
                                                origin: bounds.origin
                                                    + gpui::point(px(0.), px(-dy)),
                                                size: bounds.size,
                                            },
                                            None => bounds,
                                        };
                                    }
                                    if let Some(s) = by_tab.borrow_mut().get_mut(i) {
                                        *s = bounds;
                                    }
                                    if !folded && rename_input_is_idle {
                                        preview.observe_row(id, bounds, window);
                                    }
                                    let view = scroll.bounds();
                                    stable.borrow_mut().insert(
                                        id,
                                        (bounds.top() - scroll.offset().y - view.top()).as_f32(),
                                    );
                                    // The very first frame has no rectangle yet,
                                    // so no pill; the map it just filled is read
                                    // by the next render. Nothing else would ask
                                    // for that frame when motion is off.
                                    // `refresh` is a no-op while drawing, so ask
                                    // for the frame explicitly.
                                    if pill_wanted {
                                        window.request_animation_frame();
                                    }
                                    if reveal.get() == Some(id) {
                                        reveal.set(None);
                                        let shift = reveal_shift(
                                            (bounds.top(), bounds.bottom()),
                                            lead,
                                            (view.top(), view.bottom()),
                                        );
                                        if shift != px(0.) {
                                            let mut offset = scroll.offset();
                                            offset.y += shift;
                                            scroll.set_offset(offset);
                                            window.refresh();
                                        }
                                    }
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0(),
                    )
                    // Switched on the release, not the press: a press that turns
                    // into a drag is the tab being picked up, and a tab on its
                    // way into another tab's layout must not put itself on
                    // screen on the way there.
                    // The press answers here, under the finger; the release is
                    // what switches tabs.
                    .on_mouse_down(MouseButton::Left, {
                        let motion = motion.clone();
                        cx.listener(move |_, _, window, cx| {
                            motion.set_pressed(row_id, true);
                            window.refresh();
                            cx.stop_propagation();
                        })
                    })
                    .on_mouse_up(MouseButton::Left, {
                        let motion = motion.clone();
                        move |_, window, _cx| {
                            motion.set_pressed(row_id, false);
                            window.refresh();
                        }
                    })
                    // A press that slides off the row has ended too, or the
                    // row would sit squished until something else repainted.
                    .on_mouse_up_out(MouseButton::Left, {
                        let motion = motion.clone();
                        move |_, window, _cx| {
                            motion.set_pressed(row_id, false);
                            window.refresh();
                        }
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // This click stops the event before the row's own
                        // mouse-up listener runs: let the press go here.
                        this.sidebar_row_motion.set_pressed(row_id, false);
                        window.refresh();
                        cx.stop_propagation();
                        this.activate(i, window, cx);
                    }))
                    .child({
                        let stack = self.pane_stack(
                            tab.tree_id.get(),
                            &pane_faces,
                            &stack_surface,
                            motion_on,
                            icons_only,
                            window,
                            cx,
                        );
                        if icons_only {
                            let corner_status = agent_status.filter(|st| {
                                matches!(
                                    st,
                                    crate::core::cli_agent::AgentStatus::Working
                                        | crate::core::cli_agent::AgentStatus::Waiting
                                )
                            });
                            div()
                                .relative()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(stack)
                                .when_some(corner_status, |wrap, st| {
                                    let dot_rgb = match st {
                                        crate::core::cli_agent::AgentStatus::Working => {
                                            cx.global::<crate::ui::presets::ActiveFills>()
                                                .sidebar_working
                                        }
                                        other => attention_badge_rgb(other),
                                    };
                                    wrap.child(
                                        div()
                                            .absolute()
                                            .right(px(-2.))
                                            .bottom(px(0.))
                                            .size(px(8.))
                                            .rounded_full()
                                            .bg(gpui::rgb(dot_rgb))
                                            .border(px(1.5))
                                            .border_color(gpui::rgb(stack_fill)),
                                    )
                                })
                                .into_any_element()
                        } else {
                            stack
                        }
                    })
                    .when(!icons_only, |row| {
                        row
                            // Leading, like the chip's: the trailing end of a row is
                            // the badge's, and the close button fades in over it.
                            .when(zoomed, |row| {
                                row.child(self.zoom_mark(("sidebar-zoom", i), cx))
                            })
                            .when(asleep, |row| {
                                row.child(self.sleep_mark(("sidebar-asleep", i), cx))
                            })
                            .child(label_region)
                            // The trailing end holds only the status mark; the panes
                            // are drawn as the card stack in the leading slot.
                            .children(status_dot)
                            .when(
                                show_badges && badge_pos < 9 && close_confirm.is_none(),
                                |row| {
                                    row.child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            // The ⌘ badge stands in for the
                                            // status mark, so it keeps the
                                            // same 15px trailing inset.
                                            .pr(px(3.))
                                            .justify_end()
                                            .size(px(20.))
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if row_selected {
                                                gpui::rgb(sf.text_selected).into()
                                            } else {
                                                cx.theme().muted_foreground
                                            })
                                            .child(tab_badge_label(badge_pos)),
                                    )
                                },
                            )
                            .when(
                                close_confirm.is_some() || !(show_badges && badge_pos < 9),
                                |row| {
                                    if let Some(confirm) = close_confirm {
                                        return row.child(self.sidebar_row_confirm(i, confirm, cx));
                                    }
                                    // The 7px status mark is justified to the end
                                    // of its 20px column: 6px row pad, then 3px of
                                    // trailing padding, so its centre sits 12.5px
                                    // in from the row's right edge. Centre the 22px
                                    // close target on that same point.
                                    let close_size = 22.;
                                    let close_right = row_metrics::ROW_PAD
                                        + 3.
                                        + crate::ui::tab_strip::ROW_STATUS_DOT / 2.
                                        - close_size / 2.;
                                    // Neither the mark nor the button behind it paints
                                    // a surface: a backing keyed to the row would carry
                                    // one frame's colour while the selection pill is
                                    // crossing and read as a grey square turning white.
                                    row.child(
                                    h_flex()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .map(|d| match motion_on {
                                        // Fades in while sliding 4px leftward.
                                        true => d
                                            .right(px(
                                                close_right - 4. * (1. - close_reveal),
                                            ))
                                            .opacity(close_reveal),
                                        false => d.right(px(close_right)).opacity(0.).group_hover(
                                            SharedString::from(format!("tab-row-{i}")),
                                            |s| s.opacity(1.),
                                        ),
                                    })
                                    .child(
                                        div()
                                            .h_full()
                                            .flex()
                                            .items_center()
                                            .child(
                                            Button::new(("sidebar-close", i))
                                                .icon(Icon::new(IconName::Close).size(px(9.)))
                                                .custom(ButtonCustomVariant::new(cx).foreground(
                                                    cx.theme().secondary_foreground,
                                                ))
                                                .xsmall()
                                                // The hit target is wider than the
                                                // trailing slot, but shares its centre.
                                                .w(px(close_size))
                                                .h(px(close_size))
                                                .when(cfg!(test), |button| {
                                                    button.debug_selector(move || {
                                                        format!("sidebar-close-{i}").into()
                                                    })
                                                })
                                                .rounded(px(6.))
                                                .tooltip(t(L10nKey::TabContextCloseTab))
                                                // Held here, because the row behind it
                                                // switches tabs on the release too:
                                                // without this the same click closes
                                                // tab `i` and then activates whichever
                                                // tab slid into its place.
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        // The close click never
                                                        // reaches the row's
                                                        // mouse-up: let go here.
                                                        this.sidebar_row_motion
                                                            .set_pressed(row_id, false);
                                                        window.refresh();
                                                        cx.stop_propagation();
                                                        this.ask_before_closing_sidebar_tab(i, cx);
                                                    },
                                                )),
                                        ),
                                    ),
                            )
                                },
                            )
                    });

                let menu_app = cx.entity().downgrade();
                rows.push(row.context_menu(move |menu, window, cx| {
                    Tty7App::tab_context_menu(menu, row_id, true, &menu_app, window, cx)
                }));
                let block = match icons_only {
                    true => None,
                    false => self.sub_rows(
                        i,
                        row_id,
                        pane_faces.first(),
                        &sub_open,
                        dark_rail,
                        motion_on,
                        window,
                        cx,
                    ),
                };
                sub_blocks.push(block.map(|(block, height)| {
                    sub_height += height;
                    block
                }));
            }

            // An empty pinned group is still drawn: it is kept until deleted.
            if row_count == 0 && section.pinned().is_none() {
                continue;
            }

            let row_display: Vec<usize> = match &row_preview {
                Some(p) => {
                    if let Some(order) =
                        reordered_rows(&keys, groups, &group_key, &visible_tabs, p.from, p.target)
                    {
                        reorder::set_pending(
                            &self.reorder,
                            &Surface::SidebarRows(group_key.clone()),
                            order,
                        );
                    }
                    p.order.clone()
                }
                None => (0..rows.len()).collect(),
            };
            let mut rows: Vec<Option<ContextMenu<Stateful<Div>>>> =
                rows.into_iter().map(Some).collect();
            let rows: Vec<AnyElement> = row_display
                .into_iter()
                .map(|slot| {
                    let block = sub_blocks[slot].take();
                    // The dragged row is drawn, and the list rests on its own
                    // displacement: the row that was picked up gives up its
                    // paint, the rows it crossed travel on the motion clock,
                    // and the place it will land in is the gap they left. A
                    // wash drawn in that gap would be a second, competing
                    // statement of the same thing — and it read as a box left
                    // behind under the card.
                    let row = rows[slot]
                        .take()
                        .expect("each slot emitted once")
                        .into_any_element();
                    match block {
                        // The subagent rows share the row's place in the
                        // column, so the list's gap never doubles around a
                        // block that is still opening.
                        Some(block) => v_flex()
                            .w_full()
                            .flex_shrink(0.)
                            .child(row)
                            .child(block)
                            .into_any_element(),
                        None => row,
                    }
                })
                .collect();
            // A pinned group carries a mark. It is the only thing separating
            // it on sight from a derived one — they behave differently (a
            // `cd` moves a tab out of a repo group and never out of this
            // one), and a group pinned on a real repo would otherwise print a
            // header identical to that repo's.
            let pinned_id = section.pinned();
            let pinned = pinned_id.is_some();
            let pinned_folder: Option<SharedString> = pinned_id
                .and_then(|id| groups.get(id))
                .and_then(|g| g.folder.clone())
                .map(SharedString::from);
            let auto_key_here = group_key.as_ref().and_then(GroupKey::auto).cloned();
            let renaming_group = self
                .group_rename
                .as_ref()
                .filter(|r| Some(r.group) == pinned_id)
                .map(|r| r.input.clone());
            let folded_attention = folded
                .then(|| {
                    let mut best: Option<(crate::core::cli_agent::AgentStatus, usize)> = None;
                    for &tab_index in &visible_by_section[group_ix] {
                        let tab = &self.tabs[tab_index];
                        let count = tab.agent_attention_count(cx);
                        if count == 0 {
                            continue;
                        }
                        let status = tab
                            .agent_attention_unread_status(cx)
                            .unwrap_or(crate::core::cli_agent::AgentStatus::Done);
                        let rank = match status {
                            crate::core::cli_agent::AgentStatus::Waiting => 4,
                            crate::core::cli_agent::AgentStatus::Error => 3,
                            crate::core::cli_agent::AgentStatus::Done => 2,
                            crate::core::cli_agent::AgentStatus::Working => 1,
                            crate::core::cli_agent::AgentStatus::Idle => 0,
                        };
                        if best.as_ref().is_none_or(|(old, old_count)| {
                            let old_rank = match old {
                                crate::core::cli_agent::AgentStatus::Waiting => 4,
                                crate::core::cli_agent::AgentStatus::Error => 3,
                                crate::core::cli_agent::AgentStatus::Done => 2,
                                crate::core::cli_agent::AgentStatus::Working => 1,
                                crate::core::cli_agent::AgentStatus::Idle => 0,
                            };
                            rank > old_rank || (rank == old_rank && count > *old_count)
                        }) {
                            best = Some((status, count));
                        }
                    }
                    best
                })
                .flatten();
            let header = section.name.clone().map(|name| {
                if icons_only {
                    let key = group_key.clone();
                    let tip = format!("{name} ({row_count})");
                    return h_flex()
                        .id(("sidebar-group", group_ix))
                        .w_full()
                        .h(px(ICON_RAIL_GROUP_H))
                        .rounded(px(4.))
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(gpui::rgb(sf.hover)))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(if folded {
                            div()
                                .w(px(10.))
                                .h(px(3.))
                                .rounded_full()
                                .bg(cx.theme().muted_foreground.opacity(0.65))
                        } else {
                            div()
                                .w(px(16.))
                                .h(px(1.))
                                .rounded_full()
                                .bg(cx.theme().border)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_sidebar_group(key.as_ref(), cx)
                        }))
                        .into_any_element();
                }
                // A caption line: the name is measured against the header's
                // real chrome and elided into it, the way a row elides its own.
                let ts = window.text_system();
                // The name shares its line with the group's mark, the pin
                // (a kept group's lock), the count and — on a shut group —
                // the alert badge. Every one of them is measured out of the
                // budget, along with the bar's own gaps, so the elided name
                // cannot run under them or the trailing chevron.
                const HEADER_GAP: f32 = row_metrics::GAP;
                // Secondary text one step down from the name: iOS keeps its
                // counts and metadata at the next size down, not at the
                // smallest type on screen.
                let count_size = 0.6875 * rem;
                let count_label = row_count.to_string();
                let mut avail = row_metrics::header_budget(width)
                    - row_metrics::AVATAR
                    - HEADER_GAP
                    - row_metrics::STATUS
                    - HEADER_GAP;
                if pinned {
                    avail -= PIN_MARK_SIZE + HEADER_GAP;
                }
                if row_count > 0 {
                    avail -= measure_text(&ts, &meta_font, count_size, &count_label) + HEADER_GAP;
                }
                if folded_attention.is_some() {
                    avail -= 16. + HEADER_GAP;
                }
                let avail = avail.max(HEADER_NAME_FLOOR);
                let label = elide_label(&ts, &header_font, header_size, &name, avail);
                let hover_group = SharedString::from(format!("sidebar-group-{group_ix}"));
                // The chevron closes the line instead of leading it: it
                // shares the fixed trailing slot with the session status,
                // Inbox count and section actions.
                let chevron = {
                    let chevron =
                        Icon::new(IconName::ChevronRight).size(px(row_metrics::HEADER_ICON));
                    let chevron = match (&fold_progress, group_key.clone()) {
                        (Some(_), Some(key)) if badge_motion_enabled() && !cfg!(test) => {
                            let from = fold_from;
                            let target = fold_target;
                            // Opening is MOVE, closing is STATE: the exit
                            // is one step quicker than the entrance.
                            let fold_duration = if target > 0. { MOVE } else { STATE };
                            chevron
                                .with_animation(
                                    (
                                        SharedString::from(format!(
                                            "sidebar-group-chevron-{key:?}"
                                        )),
                                        fold_gen as usize,
                                    ),
                                    sticky_animation(fold_duration),
                                    move |icon, delta| {
                                        let share = from + (target - from) * delta;
                                        icon.rotate(radians(std::f32::consts::FRAC_PI_2 * share))
                                    },
                                )
                                .into_any_element()
                        }
                        _ => {
                            if let Some(progress) = &fold_progress {
                                progress.set(fold_target);
                            }
                            chevron
                                .rotate(radians(std::f32::consts::FRAC_PI_2 * fold_target))
                                .into_any_element()
                        }
                    };
                    div()
                        .flex_shrink_0()
                        .w(px(row_metrics::STATUS))
                        .flex()
                        .justify_center()
                        .items_center()
                        .child(chevron)
                };

                let bar = h_flex()
                    .id(("sidebar-group", group_ix))
                    .group(hover_group.clone())
                    .relative()
                    .w_full()
                    .items_center()
                    .gap(px(row_metrics::GAP))
                    .px(px(row_metrics::ROW_PAD))
                    .rounded(px(6.))
                    // The air above a heading is the list's `GROUP_GAP`;
                    // the heading itself is one short caption line.
                    .h(px(HEADER_HEIGHT))
                    .flex_shrink_0()
                    .text_size(px(header_size))
                    .text_color(cx.theme().muted_foreground)
                    .font_features(tabular())
                    .hover(|s| s.bg(gpui::rgb(sf.hover)).text_color(cx.theme().foreground))
                    .on_click(cx.listener({
                        let key = group_key.clone();
                        move |this, _, _window, cx| this.toggle_sidebar_group(key.as_ref(), cx)
                    }))
                    .when_some(group_slot, |header, slot| {
                        let (surface, slot, slots) = match slot {
                            HeaderSlot::Pinned(s) => {
                                (Surface::PinnedGroups, s, pinned_rects.clone())
                            }
                            HeaderSlot::Auto(s) => (Surface::SidebarGroups, s, group_slots.clone()),
                        };
                        let auto = auto_key_here.clone();
                        crate::ui::reorder::cursor_grab(header).on_drag(DragGroup, {
                            let state = self.reorder.clone();
                            move |_drag, grab, _window, cx| {
                                cx.stop_propagation();
                                let reorder = Reorder::new(
                                    surface.clone(),
                                    slot,
                                    slots.borrow().clone(),
                                    Axis::Vertical,
                                    px(GROUP_GAP),
                                    grab,
                                );
                                // An auto header says which group it is, so
                                // letting it go above the divider can pin it.
                                *state.borrow_mut() = Some(match auto.clone() {
                                    Some(key) => reorder.of_auto(key),
                                    None => reorder,
                                });
                                cx.new(|_| DragGroup)
                            }
                        })
                    })
                    // The mark says what kind of group this is: a folder for
                    // a group that keeps a directory (a kept folder, or a
                    // repo-derived one), an inbox for a kept label, a remote
                    // machine for a host group. It sits in a row's avatar
                    // slot, so the name below starts where a row's title does.
                    .child({
                        let mark = match &auto_key_here {
                            Some(AutoKey::SshHost(_)) => "icons/machine-remote.svg",
                            _ if pinned_folder.is_some() => "icons/sidebar-group-folder.svg",
                            _ if pinned => "icons/sidebar-group-inbox.svg",
                            _ => "icons/sidebar-group-folder.svg",
                        };
                        // The mark is the same size as Inbox / Recent and
                        // starts at the same inset, so its center shares the
                        // nav icons' vertical axis. Centering a smaller icon
                        // in the 28px slot left it both too small and off-axis.
                        div()
                            .relative()
                            .left(px(-1.))
                            .flex_shrink_0()
                            .w(px(row_metrics::AVATAR))
                            .flex()
                            .items_center()
                            .justify_start()
                            .when(cfg!(test), |slot| {
                                slot.debug_selector(|| "sidebar-group-icon-slot".into())
                            })
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .size(px(17. * sidebar_scale))
                                    .when(cfg!(test), |icon| {
                                        icon.debug_selector(|| "sidebar-group-icon-box".into())
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_start()
                                            .h_full()
                                            .w_full()
                                            .when(cfg!(test), |icon| {
                                                icon.debug_selector(|| "sidebar-group-icon".into())
                                            })
                                            .child(
                                                Icon::empty()
                                                    .path(mark)
                                                    .size(px(17. * sidebar_scale))
                                                    .flex_shrink_0(),
                                            ),
                                    ),
                            )
                    })
                    // The name and its metadata are one cluster: the pin and
                    // the count sit against the name the way a lock and a
                    // count sit against a folder in a grouped sidebar, not
                    // pushed to the far edge. The cluster takes the free
                    // width, so a short name leaves its air before the
                    // chevron rather than between the name and its count.
                    .child({
                        let mut cluster = h_flex().flex_1().min_w_0().gap(px(HEADER_GAP)).child(
                            match renaming_group {
                                Some(input) => div()
                                    .id(("sidebar-group-rename", group_ix))
                                    .flex_1()
                                    .min_w_0()
                                    // The header folds the group on click, so a
                                    // click landing in the field would shut the
                                    // very group whose name is being typed —
                                    // and take the focus with it.
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(|_, _, cx| cx.stop_propagation())
                                    // No inset of its own: the label it
                                    // replaces starts flush, and the field's
                                    // 12px padding jumped the name sideways the
                                    // moment rename began.
                                    .child(Input::new(&input).appearance(false).px_0())
                                    .into_any_element(),
                                // Elided above, so the truncation here is only
                                // the backstop for a face that measures wider
                                // than it paints.
                                None => div()
                                    .id(("sidebar-group-name", group_ix))
                                    .flex_shrink(1.)
                                    .min_w_0()
                                    .truncate()
                                    // A caption, not a title: the rows under it
                                    // are what the column is for. It keeps the
                                    // metadata's grey and only the medium weight
                                    // that lets a caption read as a heading.
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(label)
                                    // A folder group may have been renamed to
                                    // anything; the folder it keeps is what the
                                    // name stands for.
                                    .when_some(pinned_folder.clone(), |name, folder| {
                                        name.tooltip(move |window, cx| {
                                            gpui_component::tooltip::Tooltip::new(folder.clone())
                                                .build(window, cx)
                                        })
                                    })
                                    .into_any_element(),
                            },
                        );
                        // Every kept group carries the pin; it is what sets
                        // them apart from the derived groups below. On a
                        // folder group it is also the way to stop keeping it —
                        // a click unpins, and the folder's tabs fall back to
                        // the groups their cwds resolve to. A label group's
                        // mark is only a mark: without a folder there is
                        // nothing to fall back on, so letting go of it is
                        // Delete Group, in its menu, not a stray click.
                        if let Some(id) = pinned_id {
                            let mark = div()
                                .flex_shrink_0()
                                .child(Icon::empty().path(PIN_MARK).size(px(PIN_MARK_SIZE)));
                            cluster = cluster.child(match pinned_folder.is_some() {
                                false => mark.into_any_element(),
                                true => mark
                                    .id(("sidebar-group-unpin", group_ix))
                                    .cursor_pointer()
                                    .hover(|s| s.text_color(cx.theme().foreground))
                                    .tooltip(|window, cx| {
                                        gpui_component::tooltip::Tooltip::new(t(
                                            L10nKey::SidebarUnpinGroup,
                                        ))
                                        .build(window, cx)
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, _window, cx| {
                                        cx.stop_propagation();
                                        this.delete_group(id, cx);
                                    }))
                                    .into_any_element(),
                            });
                        }
                        if row_count > 0 {
                            cluster = cluster.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(count_size))
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(cx.theme().muted_foreground.opacity(0.7))
                                    .child(count_label),
                            );
                        }
                        cluster.children(folded_attention.map(|(status, count)| {
                            div()
                                .flex_shrink_0()
                                .min_w(px(16.))
                                .h(px(16.))
                                .px(px(4.))
                                .items_center()
                                .justify_center()
                                .rounded_full()
                                .bg(gpui::rgb(attention_badge_rgb(status)))
                                .text_size(px(10.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(gpui::white())
                                .child(count.min(9).to_string())
                                .into_any_element()
                        }))
                    })
                    .child(chevron);
                // Renaming is offered on a menu rather than a double click:
                // the first click of a double would fold the group, so the
                // name would be edited on a box that just shut. An auto group
                // offers no rename — it is named after its repo or host, and a
                // rename there could only lie about where its tabs are; pin it
                // first, and it is the user's to name.
                //
                // Attached last and erased to `AnyElement`, because the menu
                // wrapper changes the element's type and the arms have to
                // agree.
                let app = cx.entity().downgrade();
                let group_diff = shared_git.and_then(|shared| {
                    let SharedGit { click, rows } = shared;
                    click.map(|(host, cwd)| GroupDiff { host, cwd, rows })
                });
                match (pinned_id, auto_key_here.clone()) {
                    (Some(id), _) => {
                        let has_folder = pinned_folder.is_some();
                        bar.context_menu(move |menu, window, cx| {
                            pinned_header_menu(
                                menu,
                                id,
                                has_folder,
                                workspace_is_local,
                                group_diff.clone(),
                                &app,
                                window,
                                cx,
                            )
                        })
                        .into_any_element()
                    }
                    (None, Some(key)) => bar
                        .context_menu(move |menu, _window, _cx| {
                            auto_header_menu(menu, key.clone(), group_diff.clone(), &app)
                        })
                        .into_any_element(),
                    (None, None) => bar.into_any_element(),
                }
            });

            // A tab in the air leaves the rail as it is: nothing greys out.
            // Which group will take it is said by the one group wearing the
            // accent, not by dimming the rest — a column that fades under a
            // drag hides the very motion the drag is about.
            let (preview, slot) = match group_slot {
                Some(HeaderSlot::Pinned(s)) => (pinned_preview.as_ref(), Some(s)),
                Some(HeaderSlot::Auto(s)) => (group_preview.as_ref(), Some(s)),
                None => (None, None),
            };
            // An empty pinned group says how to fill it, in the place its
            // rows would be: a tab can be dragged onto it, or opened here.
            let empty_row = (row_count == 0 && !folded)
                .then_some(pinned_id)
                .flatten()
                .map(|id| {
                    h_flex()
                        .id(("sidebar-group-empty", group_ix))
                        .w_full()
                        .h(px(session_row_h))
                        .items_center()
                        .when(icons_only, |row| row.justify_center().gap_0())
                        .when(!icons_only, |row| row.gap(px(row_metrics::GAP)).pl_1p5())
                        .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                        .cursor_pointer()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .hover(|s| {
                            s.bg(gpui::rgb(sf.hover))
                                .text_color(cx.theme().sidebar_foreground)
                        })
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .justify_center()
                                .size(px(if icons_only { 20. } else { row_metrics::AVATAR }))
                                .child(Icon::empty().path("icons/plus.svg").xsmall()),
                        )
                        .when(!icons_only, |row| row.child(t(L10nKey::SidebarGroupNewTab)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.new_tab_in_group(GroupKey::Pinned(id), window, cx)
                        }))
                });
            let block = v_flex()
                .w_full()
                .gap(px(session_row_gap))
                // The group a tab in the air would be let go into, lit the
                // way the divider is: an accent wash and a hairline drawn
                // inside the block, so nothing about the layout moves.
                .when(
                    pinned_id.is_some_and(|id| over_group == Some(reorder::Regroup::Into(id))),
                    |b| {
                        b.rounded_md()
                            .bg(cx.theme().drag_border.opacity(0.10))
                            .shadow(vec![gpui::BoxShadow {
                                color: cx.theme().drag_border.opacity(0.35),
                                offset: gpui::point(px(0.), px(0.)),
                                blur_radius: px(0.),
                                spread_radius: px(1.),
                                inset: true,
                            }])
                    },
                )
                .children(header)
                // The rows sit in a clipped box that shrinks to nothing as the
                // group folds, so the list collapses under the header rather
                // than vanishing between two frames. The box is the only place
                // a fold can be animated: the block around it already carries
                // the group's reorder slide.
                .child({
                    // Height, not flex_grow: the list inside the scroll area
                    // is laid out at its content height, so there is no free
                    // space for a grow to take. The box is clipped from the
                    // bottom, so the rows slide up under the header as it
                    // shuts.
                    let n = visible_tabs.len() as f32;
                    let rows_height =
                        n * session_row_h + (n - 1.).max(0.) * session_row_gap + sub_height;
                    let area = v_flex()
                        .w_full()
                        .flex_shrink(0.)
                        .h(px(rows_height))
                        .overflow_hidden()
                        .child(
                            v_flex()
                                .w_full()
                                .flex_shrink(0.)
                                .gap(px(session_row_gap))
                                .children(rows),
                        );
                    match (&fold_progress, group_key.clone()) {
                        (Some(_), Some(key)) if badge_motion_enabled() && !cfg!(test) => {
                            let from = fold_from;
                            let target = fold_target;
                            // Matches the chevron above: MOVE to open,
                            // STATE to shut.
                            let fold_duration = if target > 0. { MOVE } else { STATE };
                            let progress = fold_progress.clone().expect("checked");
                            area.with_animation(
                                (
                                    SharedString::from(format!("sidebar-group-rows-{key:?}")),
                                    fold_gen as usize,
                                ),
                                sticky_animation(fold_duration),
                                move |area, delta| {
                                    let share = from + (target - from) * delta;
                                    progress.set(share);
                                    area.h(px(rows_height * share)).opacity(share)
                                },
                            )
                            .into_any_element()
                        }
                        _ => {
                            if let Some(progress) = &fold_progress {
                                progress.set(fold_target);
                            }
                            area.h(px(rows_height * fold_target)).into_any_element()
                        }
                    }
                })
                .children(empty_row)
                .child(
                    canvas(
                        {
                            let slots = match group_slot {
                                Some(HeaderSlot::Pinned(_)) => pinned_rects.clone(),
                                _ => group_slots.clone(),
                            };
                            let landing = self.sidebar_group_slots.clone();
                            // Only a pinned group is recorded, so a drag
                            // looking for somewhere to land finds nothing over
                            // an auto group or over Ungrouped.
                            move |bounds, _window, _cx| {
                                if let Some(slot) = slot
                                    && let Some(s) = slots.borrow_mut().get_mut(slot)
                                {
                                    *s = bounds;
                                }
                                if let Some(id) = pinned_id {
                                    landing.borrow_mut().push((id, bounds));
                                }
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                );

            any_rows = true;
            list = list.child(match (preview, slot) {
                (Some(p), Some(slot)) if p.from == slot => {
                    deferred(block.relative().top(p.held)).into_any_element()
                }
                (Some(p), Some(slot)) => {
                    let offset = p.offsets[slot].as_f32();
                    block
                        .with_animation(
                            (
                                SharedString::from(format!("group-slide-{}", p.generation)),
                                slot,
                            ),
                            sticky_animation(MOVE),
                            move |el, delta| el.top(px(offset * (1. - delta))),
                        )
                        .into_any_element()
                }
                _ => block.into_any_element(),
            });
        }
        if !reveal_drawn {
            self.sidebar_reveal.set(None);
        }
        if show_divider && !divider_drawn {
            list = list.child(self.sidebar_divider(divider_lit, divider_zone, cx));
        }

        // The room under the last row. Right-clicking a row opens that tab's
        // menu, so the list's own — new tab, new group — lives here rather
        // than on the list, where it would open over every row's as well.
        // It keeps a row's height when the list scrolls, so there is always
        // somewhere to click.
        list = list.child(
            div()
                .id("tab-sidebar-empty")
                .flex_1()
                .min_h(px(ROW_HEIGHT))
                .context_menu({
                    let app = cx.entity().downgrade();
                    move |menu, _window, _cx| {
                        let new_tab = app.clone();
                        let new_group = app.clone();
                        menu.min_w(px(200.))
                            .item(PopupMenuItem::new(t(L10nKey::AppMenuNewTab)).on_click(
                                move |_, window, cx| {
                                    let _ = new_tab.update(cx, |this, cx| this.new_tab(window, cx));
                                },
                            ))
                            .item(PopupMenuItem::new(t(L10nKey::SidebarNewGroup)).on_click(
                                move |_, window, cx| {
                                    let _ = new_group
                                        .update(cx, |this, cx| this.new_empty_group(window, cx));
                                },
                            ))
                    }
                }),
        );

        if !any_rows && !query.is_empty() {
            list = list.child(
                div()
                    .px_2()
                    .py_3()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::ui::i18n::t_fmt(
                        crate::ui::i18n::L10nKey::SettingsNothingMatches,
                        &[("query", &query)],
                    )),
            );
        }

        // On screen at rest unless the Appearance switch says otherwise; then
        // these two tiles wait for the pointer to reach the rail. The mark
        // stays either way — it names the window rather than doing anything.
        // Our config has no appearance switch for the title-bar tiles; they
        // are always on screen at rest, and the hover reveal never fires.
        let auto_hide_chrome = false;
        let chrome_shown = crate::ui::app::titlebar_chrome_shown(
            auto_hide_chrome,
            self.sidebar_chrome_hover.get(),
        );
        let controls = h_flex()
            .when(self.local_window_chrome(cx), |row| {
                row.mt(px(crate::ui::pane_header::INSET))
            })
            .flex_shrink_0()
            .when(cfg!(test), |row| {
                row.debug_selector(|| "sidebar-titlebar-row".into())
            })
            .title_strip_row(px(TITLE_BAR_BORDER), cx.theme().transparent)
            .justify_end()
            .gap(px(2.))
            .pr(px(RAIL_INSET))
            .when_some(crate::ui::app::window_mark(), |row, mark| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .pl(px(crate::ui::app::CONTENT_INSET))
                        .child(mark),
                )
                .child(div().flex_1().min_w(px(GRAB_HANDLE_W)))
            })
            .child(
                crate::ui::app::resting_chrome(
                    h_flex().h_full().occlude().flex_shrink_0(),
                    chrome_shown,
                )
                // The rail's own top row holds only rail/session controls
                // (`+` and collapse); global app controls (notifications,
                // theme, settings) live in the top-right window chrome.
                .child(self.new_tab_button("sidebar-add", cx)),
            )
            .child(
                crate::ui::app::resting_chrome(
                    h_flex().h_full().occlude().flex_shrink_0(),
                    chrome_shown,
                )
                .child(
                    crate::ui::tab_strip::titlebar_tile(
                        Button::new("sidebar-collapse")
                            .icon(Icon::empty().path("icons/panel-left.svg"))
                            .when(cfg!(test), |button| {
                                button.debug_selector(|| "sidebar-collapse-button".into())
                            }),
                        crate::ui::app::TILE_GLYPH,
                        cx,
                    )
                    .tooltip_element(crate::ui::tab_strip::chord_tooltip(
                        t(L10nKey::TabTooltipHideSidebar),
                        "ToggleLeftPanel",
                        cx,
                    ))
                    .on_click(
                        cx.listener(|this, _, window, cx| this.toggle_left_panel(window, cx)),
                    ),
                ),
            );
        let sidebar_family = cx
            .global::<Config>()
            .sidebar_font_family
            .clone()
            .map(gpui::SharedString::from)
            .unwrap_or_else(|| crate::ui::theme::stock_ui_font(cx));
        // The Inbox badge counts what is stuck on the user: failed runs and
        // runs whose agent is gone. Untouched ideas and work in flight are
        // not a reason to look.
        let inbox_count = self.todo_attention(cx);
        let workspace_head = v_flex()
            .w_full()
            .flex_shrink_0()
            .gap(px(ROW_GAP))
            .px(px(if icons_only {
                0.
            } else {
                row_metrics::LIST_PAD
            }))
            .pt(px(2.))
            .pb(px(10.))
            .child(
                // One quiet destination above the session list. It keeps the
                // list's leading column, row inset and type scale, so the nav
                // reads as the first row of the rail rather than a tab bolted
                // onto it: a bare glyph, a medium label and a plain count —
                // no second pill competing with the session rows below.
                h_flex()
                    .id("sidebar-todo")
                    .w_full()
                    .when(cfg!(test), |row| {
                        row.debug_selector(|| "sidebar-todo".into())
                    })
                    .h(px(36. * sidebar_scale))
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(row_metrics::GAP))
                    .px(px(row_metrics::ROW_PAD))
                    .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                    .cursor_pointer()
                    .when(self.todo_open && !self.recent_open, |row| {
                        row.bg(gpui::rgb(sf.selected))
                    })
                    // An open row keeps its selected plate under the pointer:
                    // the hover rung is darker, and swapping to it would make
                    // the destination look like it lost its selection.
                    .when(!self.todo_open || self.recent_open, |row| {
                        row.hover(move |s| s.bg(gpui::rgb(sf.hover)))
                    })
                    .child(
                        // The session's front card is centred in the 28px
                        // slot: its plate starts CARD_INSET in. Start the bare
                        // glyph on the plate's left edge too, with the same
                        // small optical pull-in the SVG's own margin needs.
                        // Centring the glyph left it ~6px too far right of the
                        // cards below.
                        div()
                            .relative()
                            .left(px(-1.))
                            .flex_shrink_0()
                            .w(px(row_metrics::AVATAR))
                            .flex()
                            .items_center()
                            .justify_start()
                            .when(cfg!(test), |slot| {
                                slot.debug_selector(|| "sidebar-todo-icon".into())
                            })
                            .child(
                                Icon::empty()
                                    .path("icons/sidebar-group-inbox.svg")
                                    .size(px(17. * sidebar_scale))
                                    .flex_shrink_0()
                                    .text_color(if self.todo_open && !self.recent_open {
                                        cx.theme().foreground
                                    } else {
                                        cx.theme().muted_foreground
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .font_family(sidebar_family.clone())
                            .text_size(px(13. * sidebar_scale))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(cx.theme().foreground)
                            .child("Inbox"),
                    )
                    // The slot stays in place when the count clears, so the
                    // row's right inset never moves with the task list.
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(row_metrics::STATUS))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(cfg!(test), |count| {
                                count.debug_selector(|| "sidebar-inbox-count".into())
                            })
                            .when(inbox_count > 0, |count| {
                                // The demo's list keeps counts as plain figures,
                                // not a capsule: the row already carries a plate
                                // when it is open, and two weights of grey chip
                                // made the nav shout over the sessions.
                                count
                                    .font_family(sidebar_family.clone())
                                    .font_features(tabular())
                                    .text_size(px(11. * sidebar_scale))
                                    .text_color(cx.theme().muted_foreground.opacity(0.85))
                                    .child(inbox_count.to_string())
                            }),
                    )
                    .on_click(cx.listener(|this, _, window, cx| this.open_todo(window, cx))),
            );

        let recent_active = self.todo_open && self.recent_open;
        let workspace_head = workspace_head.child(
            h_flex()
                .id("sidebar-recent")
                .w_full()
                .when(cfg!(test), |row| {
                    row.debug_selector(|| "sidebar-recent".into())
                })
                .h(px(36. * sidebar_scale))
                .items_center()
                .gap(px(row_metrics::GAP))
                .px(px(row_metrics::ROW_PAD))
                .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                .cursor_pointer()
                .when(recent_active, |row| row.bg(gpui::rgb(sf.selected)))
                .when(!recent_active, |row| {
                    row.hover(move |s| s.bg(gpui::rgb(sf.hover)))
                })
                .child(
                    // The session's front card is centred in the same slot,
                    // not left-aligned: a bare glyph centred in the 28px slot
                    // sat ~6px too far right. Left-align the slot at the
                    // card's own inset, with the SVG's small optical margin.
                    div()
                        .relative()
                        .left(px(-1.))
                        .flex_shrink_0()
                        .w(px(row_metrics::AVATAR))
                        .flex()
                        .items_center()
                        .justify_start()
                        .when(cfg!(test), |slot| {
                            slot.debug_selector(|| "sidebar-recent-icon".into())
                        })
                        .child(
                            Icon::empty()
                                .path("icons/clock.svg")
                                .size(px(17. * sidebar_scale))
                                .text_color(cx.theme().muted_foreground),
                        ),
                )
                .child(
                    div()
                        .font_family(sidebar_family.clone())
                        .text_size(px(13. * sidebar_scale))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(t(L10nKey::SidebarRecentGroup)),
                )
                .on_click(cx.listener(|this, _, window, cx| this.open_recent(window, cx))),
        );

        let container: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
        let drag_sample = self.sidebar_width_drag.clone();
        // Read while there is still a `cx` to read it from: the drag handler
        // below only ever sees a `Window`, and the cap it clamps against has to
        // be the same one the layout applies or the sidebar springs back from
        // wherever it was dropped.
        let others_floor = self.right_panel_floor(window, cx) + self.document_floor(cx);
        // The motion switch, read where there is still a `self`: every
        // listener below only sees the window, and the drag, its release and
        // the double-click fit must agree on whether the rail may animate.
        let rail_motion = self.sidebar_motion_enabled();
        let backing = canvas(
            {
                let container = container.clone();
                move |bounds, _window, _cx| container.set(Some(bounds))
            },
            {
                let container = container.clone();
                let width_cell = self.sidebar_width.clone();
                let dragging = self.sidebar_dragging.clone();
                let ideal_cell = self.sidebar_ideal.clone();
                let spring = self.sidebar_width_spring.clone();
                let follow = self.sidebar_width_follow.clone();
                let sample = drag_sample.clone();
                let app = cx.entity().downgrade();
                move |_bounds, _state, window, _cx| {
                    window.on_mouse_event({
                        let container = container.clone();
                        let width_cell = width_cell.clone();
                        let dragging = dragging.clone();
                        let ideal_cell = ideal_cell.clone();
                        let sample = sample.clone();
                        let follow = follow.clone();
                        let app = app.clone();
                        move |ev: &MouseMoveEvent, phase, window, cx| {
                            // `on_mouse_event` runs every listener once per
                            // phase; the second pass would resample the same
                            // pointer and zero the speed the release needs.
                            if phase != DispatchPhase::Bubble || !dragging.get() {
                                return;
                            }
                            let Some(b) = container.get() else {
                                return;
                            };
                            let Some(mut gesture) = sample.get() else {
                                return;
                            };
                            let raw = gesture
                                .update((ev.position.x - b.origin.x).as_f32(), Instant::now());
                            let moved = gesture.moved;
                            // Sub-slop jitter is a click, not a drag. Acting on
                            // it would pull the rail toward the magnet on a
                            // twitch the user never meant, and the release path
                            // deliberately saves nothing for a click.
                            if !moved {
                                sample.set(Some(gesture));
                                return;
                            }
                            let ideal = ideal_cell.get();
                            let now = Instant::now();
                            // The magnet compresses the pointer's travel as it
                            // comes near the fitted width. The drawn width
                            // chases that target with a critically damped
                            // follower (ω = 33), so a fast drag lags and then
                            // eases in, while a slow drag stays almost under
                            // the hand.
                            let target = gesture.magnet_target(ideal);
                            sample.set(Some(gesture));
                            let max = rail_ceiling(window, others_floor);
                            // The pointer's own travel sets the width and the
                            // magnet damps it; the rails are this layout's own,
                            // so the drag stops where the window would refuse to
                            // paint it anyway.
                            let target = target.clamp(row_metrics::AVATAR * 1.2, max);
                            if should_collapse(raw, row_metrics::AVATAR) {
                                dragging.set(false);
                                sample.set(None);
                                follow.borrow_mut().take();
                                // Use the existing panel-close motion from the
                                // width currently on screen, without waiting for release.
                                let _ = app.update(cx, |this, cx| {
                                    this.toggle_left_panel(window, cx);
                                });
                                return;
                            }
                            let drawing = width_cell.get();
                            {
                                let mut slot = follow.borrow_mut();
                                match slot.as_mut() {
                                    Some(existing) => existing.retarget(now, target),
                                    None => {
                                        *slot = Some(WidthFollower::new(now, drawing, target));
                                    }
                                }
                            }
                            let drawn = follow.borrow_mut().as_mut().unwrap().advance(now);
                            width_cell.set(drawn);
                            window.refresh();
                        }
                    });
                    window.on_mouse_event({
                        let width_cell = width_cell.clone();
                        let dragging = dragging.clone();
                        let ideal_cell = ideal_cell.clone();
                        let spring = spring.clone();
                        let sample = sample.clone();
                        let app = app.clone();
                        move |_ev: &MouseUpEvent, phase, window, cx| {
                            if phase != DispatchPhase::Bubble || !dragging.get() {
                                return;
                            }
                            dragging.set(false);
                            let Some(gesture) = sample.replace(None) else {
                                return;
                            };
                            let now = Instant::now();
                            let follower = follow.borrow_mut().take();
                            // Nothing follows a drag any more, but a release
                            // spring from an earlier gesture could still be in
                            // the cell. Take its live value so the rail does
                            // not jump to an older width first.
                            let w = spring
                                .borrow_mut()
                                .take()
                                .map(|spring| spring.value(now))
                                .or_else(|| follower.map(|follower| follower.value(now)))
                                .unwrap_or_else(|| width_cell.get());
                            width_cell.set(w);
                            if !gesture.moved {
                                window.refresh();
                                return;
                            }
                            let speed = gesture.release_speed(now);
                            let max = rail_ceiling(window, others_floor);
                            let ideal = ideal_cell.get();
                            // The follower's target is the width the pointer
                            // asked for, not the lagging drawn value: on a
                            // release the rail keeps chasing it to the same
                            // place the hand was heading.
                            let intended = follower
                                .map(|follower| follower.target())
                                .unwrap_or(w)
                                .clamp(row_metrics::AVATAR * 1.2, max);
                            let target = if icon_only(gesture.last, row_metrics::AVATAR) {
                                Some(icon_rest(row_metrics::AVATAR))
                            } else if (intended - ideal).abs() <= SNAP_RADIUS {
                                // Let go on the magnet: the width glides the
                                // last few pixels onto the fitted width. The
                                // field is what slowed the hand down; it does
                                // not take a width chosen further away.
                                Some(ideal.clamp(row_metrics::AVATAR * 1.2, max))
                            } else if intended < row_metrics::AVATAR * 1.2 || intended > max {
                                Some(intended.clamp(row_metrics::AVATAR * 1.2, max))
                            } else {
                                None
                            };
                            // A release with no target leaves the rail exactly
                            // where the gesture left it; the width is still
                            // recorded below.
                            let resting = target
                                .unwrap_or(intended)
                                .clamp(row_metrics::AVATAR * 1.2, max);
                            let chase_velocity = |target: f32| {
                                let distance = target - w;
                                if distance.abs() < FOLLOW_LAND {
                                    return 0.;
                                }
                                if distance * speed > 0. {
                                    speed.signum()
                                        * speed.abs().min(DRAG_FOLLOW_OMEGA * distance.abs())
                                } else {
                                    speed
                                }
                            };
                            if let Some(target) = target {
                                if rail_motion {
                                    *spring.borrow_mut() = Some(WidthSpring::new(
                                        now,
                                        w,
                                        target,
                                        chase_velocity(target),
                                        FOLLOW_SPRING,
                                    ));
                                } else {
                                    width_cell.set(target);
                                }
                            } else if rail_motion {
                                // Keep the same damping as the drag even when
                                // no magnet or rail edge asks for a snap.
                                *spring.borrow_mut() = Some(WidthSpring::new(
                                    now,
                                    w,
                                    intended,
                                    chase_velocity(intended),
                                    FOLLOW_SPRING,
                                ));
                            } else {
                                width_cell.set(intended);
                            }
                            // A release that moved the rail is the only one
                            // worth a write: `Config::save` rewrites the whole
                            // file, and a press that ends where it started has
                            // nothing to say. Saving goes through the settings
                            // path so a failed write is reported rather than
                            // lost with the drag.
                            let _ = app.update(cx, |this, cx| {
                                if cx.global::<Config>().sidebar_width != resting {
                                    this.update_config(cx, |cfg| cfg.sidebar_width = resting);
                                }
                            });
                            window.refresh();
                        }
                    });
                }
            },
        )
        .absolute()
        .size_full();

        // The divider wears the same affordance as the rest of the rail: a
        // grip at rest and the live number beside it. There is deliberately
        // no line at the ideal — the magnet shows itself through the grip's
        // weight and the easing of the width, not a second ruler.
        let magnet = magnet_strength(width, ideal);
        let caught = self.sidebar_dragging.get() && magnet > 0.55;
        let show_hint = self.sidebar_dragging.get() || self.sidebar_width_hover.get();
        let grip_height = 26.
            + if self.sidebar_dragging.get() {
                6. * magnet
            } else {
                0.
            };
        let accent = cx.theme().accent;
        let muted = cx.theme().muted_foreground;
        let handle = div()
            .id("sidebar-resize-handle")
            .when(cfg!(test), |handle| {
                handle.debug_selector(|| "sidebar-resize-handle".into())
            })
            .group("sidebar-resize")
            .occlude()
            .absolute()
            .top_0()
            .right(px(-(RESIZE_HANDLE_WIDTH / 2.)))
            .w(px(RESIZE_HANDLE_WIDTH))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_col_resize()
            .on_hover({
                let hover = self.sidebar_width_hover.clone();
                move |hovered: &bool, window, _cx| {
                    if hover.get() != *hovered {
                        hover.set(*hovered);
                        window.refresh();
                    }
                }
            })
            .on_mouse_down(MouseButton::Left, {
                let dragging = self.sidebar_dragging.clone();
                let spring = self.sidebar_width_spring.clone();
                let follow = self.sidebar_width_follow.clone();
                let sample = drag_sample.clone();
                let width_cell = self.sidebar_width.clone();
                let container = container.clone();
                move |ev, window, _cx| {
                    // A fresh grab owns the width from this pixel, even if a
                    // restore was still travelling.
                    spring.borrow_mut().take();
                    follow.borrow_mut().take();
                    let Some(bounds) = container.get() else {
                        return;
                    };
                    // The cell can hold a width the window is too narrow to
                    // paint (a saved value from a wider display, or a layout
                    // that grew a right panel). The divider is drawn at the
                    // clamped width, so the gesture has to start from there or
                    // its grab offset is measured against a rail that is not
                    // on screen and the first pixels of travel do nothing.
                    let drawn = width_cell.get().clamp(
                        row_metrics::AVATAR * 1.2,
                        rail_ceiling(window, others_floor),
                    );
                    let gesture = WidthDrag::new(
                        (ev.position.x - bounds.origin.x).as_f32(),
                        drawn,
                        Instant::now(),
                    );
                    sample.set(Some(gesture));
                    dragging.set(true);
                    window.refresh();
                }
            })
            .on_click({
                let ideal_cell = self.sidebar_ideal.clone();
                let width_cell = self.sidebar_width.clone();
                let spring = self.sidebar_width_spring.clone();
                let view = cx.entity_id();
                let app = cx.entity().downgrade();
                move |event: &gpui::ClickEvent, _window, cx| {
                    if event.click_count() < 2 {
                        return;
                    }
                    // A double-click fits once; it does not hand the rail to
                    // a controller that follows every future title change.
                    let now = Instant::now();
                    let target = ideal_cell.get();
                    if rail_motion {
                        *spring.borrow_mut() = Some(WidthSpring::new(
                            now,
                            width_cell.get(),
                            target,
                            0.,
                            FIT_SPRING,
                        ));
                    } else {
                        width_cell.set(target);
                    }
                    // Same settings path as every other saved width, so a
                    // failed write is reported instead of vanishing.
                    let _ = app.update(cx, |this, cx| {
                        if cx.global::<Config>().sidebar_width != target {
                            this.update_config(cx, |cfg| cfg.sidebar_width = target);
                        }
                    });
                    // An event handler runs outside paint, where
                    // `request_animation_frame` cannot identify the view it
                    // would notify. Notify this view instead; the next render's
                    // width tick schedules the spring's frames.
                    cx.notify(view);
                }
            })
            .child(
                div()
                    .w(px(3.))
                    .h(px(grip_height))
                    .rounded(px(1.5))
                    .bg(if caught { accent } else { muted })
                    .opacity(if show_hint { 1. } else { 0. })
                    .when(show_hint && magnet > 0.2, |grip| {
                        grip.shadow(vec![gpui::BoxShadow {
                            color: accent.opacity(0.15 + 0.35 * magnet),
                            offset: gpui::point(px(0.), px(0.)),
                            blur_radius: px(5. + 9. * magnet),
                            spread_radius: px(0.5 + 1.5 * magnet),
                            inset: false,
                        }])
                    }),
            );

        div()
            .relative()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .bg(crate::ui::pane_surface::workspace_color(cx))
            .child(backing)
            .child(
                // Real pixels, not `size_full`: the rail's own width is a
                // definite `px`, but a percentage off it is still a percentage,
                // and on the passes that size this column from its content it
                // resolves against nothing. Everything below asks for `w_full`
                // — the tab rows, their group blocks, the scroll area — so one
                // unresolved link here collapsed the whole chain and every row
                // fell back to hugging the longest tab name.
                v_flex()
                    .w(px(width))
                    .h_full()
                    .when(!icons_only, |col| {
                        col.child(crate::ui::app::title_bar_drag(
                            controls.id("sidebar-titlebar-drag"),
                            "sidebar-titlebar-drag",
                            window,
                            cx,
                        ))
                        .child(workspace_head)
                    })
                    .when(icons_only, |col| {
                        let inbox_active = self.todo_open && !self.recent_open;
                        let icon_brand_row = h_flex()
                            .when(self.local_window_chrome(cx), |row| {
                                row.mt(px(crate::ui::pane_header::INSET))
                            })
                            .flex_shrink_0()
                            .title_strip_row(px(TITLE_BAR_BORDER), cx.theme().transparent)
                            .w_full()
                            .items_center()
                            .justify_center()
                            .when_some(
                                crate::ui::app::window_mark_sized(ICON_RAIL_BRAND_SIZE),
                                |row, mark| {
                                    row.child(
                                        div()
                                            .id("sidebar-icon-brand")
                                            .when(cfg!(test), |tile| {
                                                tile.debug_selector(|| "sidebar-icon-brand".into())
                                            })
                                            .occlude()
                                            .flex_shrink_0()
                                            .w(px(ICON_RAIL_TILE_W))
                                            .h(px(ICON_RAIL_TILE_H))
                                            .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(gpui::rgb(sf.hover)))
                                            .tooltip(|window, cx| {
                                                Tooltip::new("tty7").build(window, cx)
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.expand_icon_rail(window, cx);
                                            }))
                                            .child(mark),
                                    )
                                },
                            );

                        let icon_nav = v_flex()
                            .w_full()
                            .flex_shrink_0()
                            .items_center()
                            .pt(px(4.))
                            .gap(px(ICON_RAIL_GAP))
                            .child(
                                div()
                                    .id("sidebar-icon-inbox")
                                    .when(cfg!(test), |tile| {
                                        tile.debug_selector(|| "sidebar-icon-inbox".into())
                                    })
                                    .relative()
                                    .flex_shrink_0()
                                    .w(px(ICON_RAIL_TILE_W))
                                    .h(px(ICON_RAIL_TILE_H))
                                    .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .when(inbox_active, |tile| tile.bg(gpui::rgb(sf.selected)))
                                    .when(!inbox_active, |tile| {
                                        tile.hover(move |s| s.bg(gpui::rgb(sf.hover)))
                                    })
                                    .tooltip(|window, cx| Tooltip::new("Inbox").build(window, cx))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_todo(window, cx)
                                    }))
                                    .child(
                                        Icon::empty()
                                            .path("icons/sidebar-group-inbox.svg")
                                            .size(px(17. * sidebar_scale))
                                            .text_color(if inbox_active {
                                                cx.theme().foreground
                                            } else {
                                                cx.theme().muted_foreground
                                            }),
                                    )
                                    .when(inbox_count > 0, |tile| {
                                        tile.child(
                                            div()
                                                .absolute()
                                                .top(px(4.))
                                                .right(px(4.))
                                                .min_w(px(14.))
                                                .h(px(14.))
                                                .px(px(3.))
                                                .rounded_full()
                                                .bg(cx.theme().accent)
                                                .border(px(1.5))
                                                .border_color(gpui::rgb(sf.base))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .font_family(sidebar_family.clone())
                                                .font_features(tabular())
                                                .text_size(px(9.))
                                                .line_height(px(11.))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(gpui::white())
                                                .child(inbox_count.to_string()),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .id("sidebar-icon-recent")
                                    .when(cfg!(test), |tile| {
                                        tile.debug_selector(|| "sidebar-icon-recent".into())
                                    })
                                    .flex_shrink_0()
                                    .w(px(ICON_RAIL_TILE_W))
                                    .h(px(ICON_RAIL_TILE_H))
                                    .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .when(recent_active, |tile| tile.bg(gpui::rgb(sf.selected)))
                                    .when(!recent_active, |tile| {
                                        tile.hover(move |s| s.bg(gpui::rgb(sf.hover)))
                                    })
                                    .tooltip(|window, cx| {
                                        Tooltip::new(t(L10nKey::SidebarRecentGroup))
                                            .build(window, cx)
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.open_recent(window, cx)
                                    }))
                                    .child(
                                        Icon::empty()
                                            .path("icons/clock.svg")
                                            .size(px(17. * sidebar_scale))
                                            .text_color(if recent_active {
                                                cx.theme().foreground
                                            } else {
                                                cx.theme().muted_foreground
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .pt(px(6.))
                                    .pb(px(8.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .w(px(20.))
                                            .h(px(1.))
                                            .rounded_full()
                                            .bg(cx.theme().border),
                                    ),
                            );

                        col.child(crate::ui::app::title_bar_drag(
                            icon_brand_row.id("sidebar-icon-titlebar-drag"),
                            "sidebar-icon-titlebar-drag",
                            window,
                            cx,
                        ))
                        .child(icon_nav)
                    })
                    .child({
                        let col = v_flex().relative().flex_1().min_h_0().w_full().child(
                            crate::ui::scrollbar::with_vertical_scrollbar(
                                "tab-sidebar-scrollbar",
                                list,
                                &self.sidebar_scroll,
                            ),
                        );
                        col.into_any_element()
                    })
                    .when(icons_only, |col| {
                        let expand_tip = t(L10nKey::TabTooltipShowSidebar);
                        let new_tab_tip = t(L10nKey::AppMenuNewTab);
                        col.child(
                            v_flex()
                                .w_full()
                                .flex_shrink_0()
                                .items_center()
                                .border_t_1()
                                .border_color(cx.theme().border)
                                .pt(px(8.))
                                .pb(px(10.))
                                .gap(px(ICON_RAIL_GAP))
                                .child(
                                    div()
                                        .id("sidebar-icon-add")
                                        .when(cfg!(test), |tile| {
                                            tile.debug_selector(|| "sidebar-icon-add".into())
                                        })
                                        .flex_shrink_0()
                                        .w(px(ICON_RAIL_TILE_W))
                                        .h(px(ICON_RAIL_TILE_H))
                                        .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(gpui::rgb(sf.hover)))
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(new_tab_tip).build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.new_tab(window, cx);
                                        }))
                                        .child(
                                            Icon::empty()
                                                .path("icons/plus.svg")
                                                .size(px(16.))
                                                .text_color(cx.theme().muted_foreground),
                                        ),
                                )
                                .child(self.render_usage_icon_tile(
                                    ICON_RAIL_TILE_W,
                                    ICON_RAIL_TILE_H,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .id("sidebar-icon-expand")
                                        .when(cfg!(test), |tile| {
                                            tile.debug_selector(|| "sidebar-icon-expand".into())
                                        })
                                        .flex_shrink_0()
                                        .w(px(ICON_RAIL_TILE_W))
                                        .h(px(ICON_RAIL_TILE_H))
                                        .rounded(crate::ui::rounding::SIDEBAR_ROW_RADIUS)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(gpui::rgb(sf.hover)))
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(expand_tip).build(window, cx)
                                        })
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.expand_icon_rail(window, cx);
                                        }))
                                        .child(
                                            Icon::empty()
                                                .path("icons/panel-left.svg")
                                                .size(px(16.))
                                                .text_color(cx.theme().muted_foreground),
                                        ),
                                ),
                        )
                    })
                    .when(!icons_only, |col| {
                        col.child(self.render_usage_dock(width, sidebar_scale, cx))
                    })
                    // The rail's last row: the model trigger and the thinking
                    // pill, spanning the full rail width. Outside the scrolling
                    // column, so no amount of list content can push it off the
                    // bottom.
                    .when(!icons_only, |col| {
                        col.child(self.model_bar(sidebar_family.clone(), sidebar_scale, cx))
                    }),
            )
            // Temporary editor space is not a resize starting point.
            .when(!self.sidebar_rename_expands_rail(), |rail| {
                rail.child(handle)
            })
            .when(show_hint && !self.sidebar_rename_expands_rail(), |rail| {
                rail.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right(px(10.))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .bg(crate::ui::pane_surface::workspace_color(cx))
                                .border_1()
                                .border_color(cx.theme().border)
                                .text_size(px(10.5))
                                .font_family(cx.theme().font_family.clone())
                                .text_color(if caught { accent } else { muted })
                                // The accent says the pointer is inside the
                                // magnet's field, not that a controller owns
                                // the width.
                                .child(if caught {
                                    format!("{width:.0} px · magnet")
                                } else {
                                    format!("{width:.0} px")
                                }),
                        ),
                )
            })
            .when(auto_hide_chrome, |rail| {
                rail.child(crate::ui::app::hover_sheet(
                    "sidebar-chrome-hover",
                    &self.sidebar_chrome_hover,
                ))
            })
    }

    /// The boundary between the kept groups and the derived ones, recording
    /// where it lies so a drag next frame can tell which side it is on.
    ///
    /// Not drawn at rest — the mark on each kept header already says which
    /// side a group is on, and a hairline across the list was one more rule
    /// for the eye to cross. It keeps its place in the layout all the same, so
    /// nothing jumps when a drag starts, and shows as a line only while it is
    /// the target: when letting go would pin a header or hand a tab back.
    ///
    /// With nothing pinned yet it only appears while an auto header is being
    /// carried, and then as a drop zone rather than a hairline: a one-pixel
    /// line at the very top of the list is not something anyone could aim
    /// above. `lit` while letting go would pin the header, or hand a kept tab
    /// back to auto grouping.
    fn sidebar_divider(&self, lit: bool, zone: bool, cx: &Context<Self>) -> AnyElement {
        let bounds = self.sidebar_divider.clone();
        let ink = match (lit, zone) {
            (true, _) => cx.theme().drag_border,
            (false, true) => cx.theme().sidebar_border,
            (false, false) => gpui::transparent_black(),
        };
        let body = match zone {
            true => h_flex()
                .h(px(ROW_HEIGHT))
                .w_full()
                .items_center()
                .justify_center()
                .rounded(crate::ui::rounding::CARD_RADIUS)
                .border_1()
                .border_color(ink)
                .when(lit, |d| d.bg(cx.theme().drag_border.opacity(0.15)))
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t(L10nKey::SidebarDropToPin))
                .into_any_element(),
            false => div()
                .w_full()
                .h(px(if lit { 2. } else { 1. }))
                .bg(ink)
                .into_any_element(),
        };
        v_flex()
            .id("sidebar-divider")
            .relative()
            .w_full()
            .px_2()
            .map(|d| match zone {
                true => d.pt(px(4.)).pb(px(2.)),
                // The rule takes up the gap between two groups instead of
                // adding one of its own: as a child of the list it would
                // otherwise sit between two `GROUP_GAP`s, and kept groups
                // stood more than twice as far from the rest as groups stand
                // from each other.
                false => d.h(px(GROUP_GAP)).my(px(-GROUP_GAP)).justify_center(),
            })
            .child(
                canvas(move |b, _window, _cx| bounds.set(Some(b)), |_, _, _, _| {})
                    .absolute()
                    .inset_0(),
            )
            .child(body)
            .into_any_element()
    }

    /// Where a tab being dragged in the sidebar would land if let go now,
    /// when that is somewhere other than a new place in its own group.
    ///
    /// Over a pinned group it did not come from, into that group; anywhere
    /// below the divider, back to auto grouping — but only for a tab that is
    /// in a pinned group, since one that is not already is auto grouped and
    /// a drag that would change nothing offers nothing, falling back to plain
    /// reordering.
    ///
    /// No auto group is a target. Its membership is decided by its tabs'
    /// cwds, so "put this tab in tty7" is a request the sidebar has no honest
    /// way to honour; the only thing a drop below the divider can mean is
    /// "stop keeping this tab by hand".
    fn sidebar_regroup_target(&self, window: &Window) -> Option<reorder::Regroup> {
        let dragged = crate::ui::reorder::dragged_sidebar_tab(&self.reorder)?;
        let here = self
            .tabs
            .iter()
            .find(|t| t.tree_id.get() == dragged)
            .and_then(|t| t.group.get())
            .filter(|g| self.sidebar_groups.contains(*g));
        let pointer = window.mouse_position();
        if let Some((id, _)) = self
            .sidebar_group_slots
            .borrow()
            .iter()
            .find(|(_, bounds)| bounds.contains(&pointer))
        {
            return (Some(*id) != here).then_some(reorder::Regroup::Into(*id));
        }
        let below = self
            .sidebar_divider
            .get()
            .is_some_and(|d| pointer.y >= d.origin.y);
        (below && here.is_some()).then_some(reorder::Regroup::ToAuto)
    }

    /// The pinned groups there are, in sidebar order, with the name each
    /// header reads — for menus that offer them.
    pub(crate) fn pinned_group_names(&self) -> Vec<(GroupId, String)> {
        let names = pinned_names(&self.sidebar_groups.pinned);
        self.sidebar_groups
            .pinned
            .iter()
            .map(|g| g.id)
            .zip(names)
            .collect()
    }

    /// Change this workspace's groups, and send the change to the machine so
    /// every other window onto the workspace draws it too.
    pub(crate) fn edit_groups(
        &mut self,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut WorkspaceGroups),
    ) {
        edit(&mut self.sidebar_groups);
        // Up as one `WorkspaceSetGroups`, queued ahead of any `TabSetGroup`
        // the same edit made — which the save below sends.
        crate::ui::tree_sync::push_groups(cx, self.workspace, self.sidebar_groups.clone());
        self.save_session(cx);
        cx.notify();
    }

    /// Take the workspace's groups as another window, or the machine, has them.
    ///
    /// Every tab's [`EntryWatch`](crate::core::group_key::EntryWatch) starts
    /// over from where it is. A folder that arrives from elsewhere is not one
    /// this window's tabs walked into — and in particular, a window that drew
    /// a frame before its copy of the groups landed saw no folders at all, so
    /// without this every tab sitting in a pinned folder at launch would read
    /// the groups landing as an entry, and a tab dragged out of its folder
    /// group would be pulled back in on every start. The window that pinned
    /// the folder gathers the tabs itself and says so tab by tab.
    pub(crate) fn adopt_sidebar_groups(&mut self, groups: WorkspaceGroups, cx: &mut Context<Self>) {
        if self.sidebar_groups == groups {
            return;
        }
        self.sidebar_groups = groups;
        for tab in &self.tabs {
            tab.folder_watch
                .set(crate::core::group_key::EntryWatch::baseline());
        }
        cx.notify();
    }

    /// Put the dragged tab where it was dropped.
    ///
    /// By id rather than index: a drag is several frames long, and a tab
    /// closing anywhere else in that time would shift every index after it.
    pub(crate) fn regroup_tab(
        &mut self,
        tab: tty7_core::core::machine::TabId,
        target: reorder::Regroup,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|t| t.tree_id.get() == tab) else {
            return;
        };
        let group = match target {
            reorder::Regroup::Into(id) => Some(id),
            reorder::Regroup::ToAuto => None,
        };
        self.set_tab_group(index, group, cx);
    }

    /// Put tab `index` in pinned group `group`, or hand it back to auto
    /// grouping when `group` is `None`.
    pub(crate) fn set_tab_group(
        &mut self,
        index: usize,
        group: Option<GroupId>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        tab.group.set(group);
        // Carries the move to the daemon as a `TabSetGroup`, so another
        // window on the same workspace sees it too.
        self.save_session(cx);
        cx.notify();
    }

    /// Put tab `index` in group `key`. An auto group's members are decided by
    /// their cwds, so a tab goes into one by pinning the group, as its
    /// header's pin does — the tab joins in the same edit.
    pub(crate) fn move_tab_to(&mut self, index: usize, key: GroupKey, cx: &mut Context<Self>) {
        match key {
            GroupKey::Pinned(id) => self.set_tab_group(index, Some(id), cx),
            GroupKey::Auto(auto) => self.pin_auto_group_with(auto, Some(index), cx),
        }
    }

    /// A name no pinned group is using yet, for a group about to be made.
    ///
    /// Name a new group from the same pool as the default group, skipping
    /// names already shown in the rail — including the default group's. Two
    /// headers reading one name are two groups nobody can tell apart, and a
    /// name taken at creation is a name that survives every restart.
    fn generated_group_name(&self) -> String {
        let taken: Vec<String> = self
            .pinned_group_names()
            .into_iter()
            .map(|(_, n)| n)
            .chain(std::iter::once(default_group_name().to_string()))
            .collect();
        let base = DEFAULT_GROUP_NAMES
            .iter()
            .map(|name| name.to_string())
            .find(|name| !taken.contains(name))
            .unwrap_or_else(|| DEFAULT_GROUP_NAMES[0].to_string());
        (1..)
            .map(|n| match n {
                1 => base.clone(),
                n => format!("{base} {n}"),
            })
            .find(|candidate| !taken.contains(candidate))
            .expect("an unbounded range always reaches an untaken name")
    }

    /// Make a new label group, put tab `index` in it.
    ///
    /// It is named on creation, like the default group: the rail never shows
    /// an unnamed placeholder, and dismissing a box cannot make the group
    /// disappear. Its header can still be renamed afterwards.
    pub(crate) fn new_tab_group(
        &mut self,
        index: usize,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let group = PinnedGroup::label(self.generated_group_name());
        if let Some(tab) = self.tabs.get(index) {
            tab.group.set(Some(group.id));
        }
        self.edit_groups(cx, |groups| groups.pinned.push(group));
    }

    /// Make a new, empty label group — the palette's "New Group". It reads
    /// like a peer of the default group (a name out of the same pool), sits at
    /// the same level, and stays empty until a tab is dragged into it or
    /// opened from its header.
    pub(crate) fn new_empty_group(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let group = PinnedGroup::label(self.generated_group_name());
        self.edit_groups(cx, |groups| groups.pinned.push(group));
    }

    /// Keep the auto group `key`: pin it, with the tabs in it now.
    ///
    /// A repo group becomes a folder group on the repo's home, so tabs that
    /// walk into the repo later join it too, and it reads the repo's name
    /// until renamed. A host group has no folder on this workspace's machine
    /// to keep, so it becomes a label group named after the host.
    ///
    /// The fold comes along: a group that was shut stays shut, rather than
    /// springing open in its new place.
    pub(crate) fn pin_auto_group(&mut self, key: AutoKey, cx: &mut Context<Self>) {
        self.pin_auto_group_with(key, None, cx);
    }

    /// [`pin_auto_group`](Self::pin_auto_group), taking tab `also` into the
    /// new group in the same edit.
    fn pin_auto_group_with(&mut self, key: AutoKey, also: Option<usize>, cx: &mut Context<Self>) {
        let mut group = match &key {
            AutoKey::Repo(root) => PinnedGroup::folder(root),
            AutoKey::SshHost(host) => PinnedGroup::label(host.clone()),
        };
        group.collapsed = self.sidebar_groups.auto_collapsed.contains(&key);
        // A repo whose folder is already kept — a tab dragged out of that
        // group while still in the repo is drawn under the repo again — joins
        // the kept group rather than making a second: two groups keeping one
        // folder split its tabs between them by nothing but list order.
        let kept = group.folder.as_deref().and_then(|folder| {
            self.sidebar_groups
                .pinned
                .iter()
                .find(|g| g.folder.as_deref() == Some(folder))
                .map(|g| g.id)
        });
        let id = kept.unwrap_or(group.id);
        let wanted = Some(GroupKey::Auto(key.clone()));
        for (i, (tab, place)) in self
            .tabs
            .iter()
            .zip(self.sidebar_group_keys(cx))
            .enumerate()
        {
            if place == wanted || also == Some(i) {
                tab.group.set(Some(id));
            }
        }
        self.edit_groups(cx, |groups| {
            groups.auto_collapsed.retain(|k| *k != key);
            if kept.is_none() {
                groups.pinned.push(group);
            }
        });
    }

    /// Pin `folder` as a group of its own — a folder dropped from Finder, or
    /// "Pin as Group" in the file tree. Pinning one that is already pinned
    /// does nothing: two groups keeping one folder would split its tabs
    /// between them by nothing but list order.
    ///
    /// Tabs already sitting in the folder are gathered in on the next frame,
    /// the way a tab walking in would be: the folder is new, so each of them
    /// has just "entered" it as far as [`EntryWatch`](crate::core::group_key::EntryWatch) can tell.
    pub(crate) fn pin_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) -> GroupId {
        let spelled = folder.to_string_lossy();
        if let Some(kept) = self
            .sidebar_groups
            .pinned
            .iter()
            .find(|g| g.folder.as_deref() == Some(&*spelled))
        {
            return kept.id;
        }
        let group = PinnedGroup::folder(&folder);
        let id = group.id;
        self.edit_groups(cx, |groups| groups.pinned.push(group));
        id
    }

    /// The palette's "Open Folder as Group…": pick a folder on this computer,
    /// pin it, and open a tab in it — "open" is the promise, and an empty group
    /// with nothing in it would not keep it.
    pub(crate) fn open_folder_as_group(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    let id = this.pin_folder(path, cx);
                    this.new_tab_in_group(GroupKey::Pinned(id), window, cx);
                });
            }
        })
        .detach();
    }

    /// Folders dropped on the sidebar from Finder or Explorer, pinned as
    /// groups. Anything that is not a directory is let fall: a file names no
    /// group, and guessing its parent would pin something nobody pointed at.
    ///
    /// Only on a workspace on this computer. A dropped path is this
    /// machine's, and a folder group keeps a directory on the workspace's
    /// host — on a remote one the same spelling names something else, or
    /// nothing at all.
    pub(crate) fn pin_dropped_folders(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if crate::core::session::WorkspaceStore::all(cx)
            .get(self.workspace)
            .is_some_and(|w| w.is_remote())
        {
            return;
        }
        for path in paths.iter().filter(|p| p.is_dir()) {
            self.pin_folder(path.clone(), cx);
        }
    }

    /// Delete pinned group `id`. Its tabs are not closed — they go back to
    /// auto grouping, which is where a tab nobody filed by hand belongs.
    ///
    /// Unpinning a folder group is the same act: the group stops being kept,
    /// and its tabs fall back to the auto groups their cwds resolve to.
    pub(crate) fn delete_group(&mut self, id: GroupId, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if tab.group.get() == Some(id) {
                tab.group.set(None);
            }
        }
        if self.group_rename.as_ref().is_some_and(|r| r.group == id) {
            self.group_rename = None;
        }
        self.edit_groups(cx, |groups| groups.pinned.retain(|g| g.id != id));
    }

    /// Point pinned group `id` at `folder`, or make it a label group when
    /// `folder` is `None`.
    ///
    /// A folder group nobody renamed reads its folder's name, and would read
    /// nothing once the folder is gone — so clearing the folder keeps the
    /// name it was showing.
    pub(crate) fn set_group_folder(
        &mut self,
        id: GroupId,
        folder: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let shown = self
            .pinned_group_names()
            .into_iter()
            .find(|(g, _)| *g == id)
            .map(|(_, n)| n);
        self.edit_groups(cx, |groups| {
            let Some(group) = groups.get_mut(id) else {
                return;
            };
            if folder.is_none() && group.given_name().is_none() {
                group.name = shown;
            }
            group.folder = folder.map(|f| f.to_string_lossy().into_owned());
        });
    }

    /// Ask for a folder for pinned group `id` with the system picker. Only
    /// for a workspace on this machine: the picker browses this computer, and
    /// a path picked here means nothing to a remote one.
    pub(crate) fn pick_group_folder(&mut self, id: GroupId, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update(cx, |this, cx| this.set_group_folder(id, Some(path), cx));
            }
        })
        .detach();
    }

    /// The directory the active tab is working in, on the workspace's host —
    /// what "Use Current Tab's Folder" pins a group to.
    pub(crate) fn active_tab_folder(&self, window: &Window, cx: &gpui::App) -> Option<PathBuf> {
        let leaf = self
            .tabs
            .get(self.active)?
            .pane
            .focused_or_first(window, cx)?;
        leaf.read(cx).effective_host_cwd()
    }

    /// Open a tab in the group drawn under `key` — a header's "+" and its
    /// menu's "New Tab".
    ///
    /// A folder group opens in its folder, a repo group in its repo; a label
    /// group has no directory of its own and opens where ⌘T would. The tab
    /// joins a pinned group outright rather than waiting for its cwd to walk
    /// in: a label group has nothing to walk into, and "new tab here" should
    /// not depend on a probe.
    pub(crate) fn new_tab_in_group(
        &mut self,
        key: GroupKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.tabs.len();
        let folder = match &key {
            GroupKey::Pinned(id) => self
                .sidebar_groups
                .get(*id)
                .and_then(|g| g.folder_path().map(Path::to_path_buf)),
            GroupKey::Auto(AutoKey::Repo(root)) => Some(root.clone()),
            GroupKey::Auto(AutoKey::SshHost(_)) => None,
        };
        match folder {
            Some(folder) => self.new_tab_at(folder, window, cx),
            None => self.new_tab(window, cx),
        }
        if self.tabs.len() == before {
            return;
        }
        if let GroupKey::Pinned(id) = key
            && let Some(tab) = self.tabs.get(self.active)
        {
            tab.group.set(Some(id));
            self.save_session(cx);
        }
    }

    /// Put the pinned groups in `order` — indices into the list as it stands.
    pub(crate) fn apply_pinned_order(&mut self, order: &[usize], cx: &mut Context<Self>) {
        let pinned = &self.sidebar_groups.pinned;
        if order.len() != pinned.len() || order.iter().enumerate().all(|(i, &o)| i == o) {
            return;
        }
        let reordered: Vec<PinnedGroup> = order
            .iter()
            .filter_map(|&i| pinned.get(i).cloned())
            .collect();
        if reordered.len() != pinned.len() {
            return;
        }
        self.edit_groups(cx, |groups| groups.pinned = reordered);
    }

    /// Open the header of pinned group `id` for renaming.
    pub(crate) fn start_group_rename(
        &mut self,
        id: GroupId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(current) = self
            .pinned_group_names()
            .into_iter()
            .find(|(g, _)| *g == id)
            .map(|(_, n)| n)
        else {
            return;
        };
        let input = Self::rename_box(current, window, cx);
        let subs = vec![cx.subscribe_in(
            &input,
            window,
            |this, _input, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } | InputEvent::Blur => {
                    this.commit_group_rename(window, cx)
                }
                _ => {}
            },
        )];
        self.group_rename = Some(crate::ui::app::GroupRename {
            group: id,
            input,
            _subs: subs,
        });
        cx.notify();
    }

    /// Write the typed name onto the group being renamed.
    pub(crate) fn commit_group_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rename) = self.group_rename.take() else {
            return;
        };
        let value = rename.input.read(cx).value().trim().to_string();
        self.edit_groups(cx, |groups| {
            let Some(group) = groups.get_mut(rename.group) else {
                return;
            };
            match (value.is_empty(), group.folder.is_some()) {
                // A folder group handed a blank name goes back to reading
                // its folder's — which is how a rename is undone.
                (true, true) => group.name = None,
                // A label group has nothing to fall back on: a blank name
                // would draw an unlabelled header, so it keeps the one it had.
                (true, false) => {}
                (false, _) => group.name = Some(value),
            }
        });
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Fold the group drawn under `key` (`None`: Ungrouped), or unfold it if
    /// it is already shut. Stored with the workspace: a group folded away is a
    /// statement about work you are done with for now, and every window onto
    /// the workspace — and the next launch — should still show it shut.
    pub(crate) fn toggle_sidebar_group(&mut self, key: Option<&GroupKey>, cx: &mut Context<Self>) {
        // The rows and the chevron both animate off this one progress, so
        // where the fold stands is read before the state flips: a toggle
        // part-way through a fold turns the group around from where it is
        // drawn, not from the end it was heading for.
        let folded_now = self.sidebar_groups.is_folded(key);
        if let Some(key) = key.cloned() {
            let (generation, progress) = match self.sidebar_group_fold.get(&key) {
                Some((generation, _, progress)) => (*generation + 1, progress.clone()),
                None => (
                    1,
                    Rc::new(Cell::new(match folded_now {
                        true => 0.,
                        false => 1.,
                    })),
                ),
            };
            let from = progress.get();
            self.sidebar_group_fold
                .insert(key, (generation, from, progress));
        }
        self.edit_groups(cx, |groups| groups.toggle_folded(key));
        // The rows are dropped on the first build that sees the clip shut. The
        // animation's last frame sets the progress at its end but draws from
        // the value the build started with, so ask for one more frame once the
        // turn is over — otherwise a shut group keeps its rows until something
        // else happens to redraw the sidebar.
        let fold_ms = if folded_now { MOVE_MS } else { STATE_MS };
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(crate::ui::motion::duration(fold_ms) + std::time::Duration::from_millis(16))
                .await;
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// Rule 2: a tab whose cwd walks into a pinned folder joins that group.
    ///
    /// Run once per frame, before anything asks where a tab is drawn. Every
    /// tab's [`EntryWatch`](crate::core::group_key::EntryWatch) is fed whether or not the tab is in a pinned group
    /// — that is what lets a tab dragged out of a folder group while it is
    /// still inside the folder stay out: the watch already knows it is
    /// inside, so staying there is no entry. Only a tab not already kept in a
    /// pinned group acts on an entry; a kept tab never leaves on its own.
    ///
    /// A tab is only looked at once its repo probe has answered. Before that
    /// the question "is it inside" has half an answer — the cwd without the
    /// repo home a worktree is matched by — and recording that half as where
    /// the tab *was* would read the other half landing a frame later as an
    /// entry, pulling every restored worktree tab into its group at launch.
    ///
    /// SSH panes are never looked at: their cwd is on another machine, and a
    /// folder pinned in this workspace names a directory on this one.
    ///
    /// Also where a tab's auto-group hint is refreshed from the live answer
    /// and, when that answer moved, sent up with the tab — so the next launch
    /// draws the tab where it last was instead of in Ungrouped.
    pub(crate) fn settle_sidebar_groups(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for tab in &self.tabs {
            let before = tab.auto_group.borrow().clone();
            changed |= self.tab_auto_group(tab, cx) != before;
        }
        let Some(cache) = cx.try_global::<GitStatusCache>() else {
            if changed {
                self.save_session(cx);
            }
            return;
        };
        let mut joined = changed;
        for tab in &self.tabs {
            let Some(leaf) = tab.pane.first_leaf() else {
                continue;
            };
            let Some(view) = leaf.terminal() else {
                continue;
            };
            let view = view.read(cx);
            if view.remote_context().is_some() {
                continue;
            }
            let Some(cwd) = view.git_status_cwd() else {
                continue;
            };
            let Some(home) = cache.known_repo_for(view.host_id(), cwd) else {
                continue;
            };
            let inside = self.sidebar_groups.folder_for(Some(cwd), home.as_deref());
            let mut watch = tab.folder_watch.get();
            let entered = watch.observe(inside);
            tab.folder_watch.set(watch);
            let kept = tab
                .group
                .get()
                .is_some_and(|g| self.sidebar_groups.contains(g));
            if let Some(id) = entered
                && !kept
            {
                tab.group.set(Some(id));
                joined = true;
            }
        }
        if joined {
            self.save_session(cx);
        }
    }

    /// The auto group tab `tab` resolves to (rule 3): the host for an SSH
    /// pane, otherwise the repo its cwd is in, otherwise none (Ungrouped).
    ///
    /// Remembered on the tab, and the memory is what answers while there is
    /// nothing to go on — a probe in flight, or a pane (a WSL one, say) whose
    /// paths no probe reaches — so a tab does not bounce through Ungrouped
    /// between one answer and the next.
    fn tab_auto_group(&self, tab: &Tab, cx: &gpui::App) -> Option<AutoKey> {
        let resolved = tab.pane.first_leaf().and_then(|leaf| {
            let view = leaf.terminal()?.read(cx);
            let host = ssh_host(view.remote_context().as_ref());
            let known = view.git_status_cwd().and_then(|cwd| {
                cx.try_global::<GitStatusCache>()?
                    .known_repo_for(view.host_id(), cwd)
            });
            auto_key(host.as_deref(), known)
        });
        if let Some(key) = resolved {
            *tab.auto_group.borrow_mut() = key;
        }
        tab.auto_group.borrow().clone()
    }

    /// Where each tab is drawn, in `self.tabs` order: its pinned group, its
    /// auto group, or `None` for Ungrouped (or for the flat list below the
    /// pinned groups, with auto grouping off).
    ///
    /// A subagent's child tab has no row of its own — it is drawn as a sub-row
    /// under its parent — so it gets no group here. `sidebar_group_keys` and
    /// every consumer must keep returning one slot per `self.tabs` entry;
    /// hiding a child is done where those indices are turned into rows.
    pub(crate) fn sidebar_group_keys(&self, cx: &gpui::App) -> Vec<Option<GroupKey>> {
        let auto_grouping = cx.global::<Config>().sidebar_auto_grouping;
        self.tabs
            .iter()
            .map(|tab| {
                // A child draws no row and must not join a section: grouping
                // it would let a drag or a fold treat it as a session, and it
                // would spend a probe every frame for a row nobody sees.
                if tab.subagent_of.is_some() {
                    return None;
                }
                // Resolved even with auto grouping off, so the remembered
                // answer is warm the moment it is turned back on.
                let auto = self.tab_auto_group(tab, cx);
                place(tab.group.get(), &self.sidebar_groups, auto_grouping, auto)
            })
            .collect()
    }

    /// Tabs that get a row of their own on the tab bar. Subagent child tabs
    /// are drawn as sub-rows under their parent, never as session rows or top
    /// chips; they stay in `self.tabs` so their terminals keep running.
    pub(crate) fn visible_tab_indices(&self) -> Vec<usize> {
        (0..self.tabs.len())
            .filter(|&i| self.tabs[i].subagent_of.is_none())
            .collect()
    }

    /// The session row that owns whatever is on screen. A subagent's child
    /// terminal has no row of its own, so the parent's row carries the
    /// selection pill while the child is being viewed.
    pub(crate) fn active_session_row(&self) -> Option<(usize, tty7_core::core::machine::TabId)> {
        let tab = self.tabs.get(self.active)?;
        let index = match tab.subagent_of.as_ref() {
            Some((owner, _)) => self.tabs.iter().position(|t| t.born == owner.tab)?,
            None => self.active,
        };
        self.tabs.get(index).map(|t| (index, t.tree_id.get()))
    }

    pub(crate) fn visual_tab_order(&self, cx: &gpui::App) -> Vec<usize> {
        if cx.global::<Config>().tab_bar_position != crate::core::config::TabBarPosition::Left {
            return self.visible_tab_indices();
        }
        let keys = self.sidebar_group_keys(cx);
        sidebar_sections(&keys, &self.sidebar_groups)
            .into_iter()
            .flat_map(|s| s.tabs)
            .filter(|&i| self.tabs[i].subagent_of.is_none())
            .collect()
    }

    /// The tabs drawn in the same run as `index`, in `self.tabs` order: its
    /// sidebar section on a left tab bar, every tab on a top one. Empty when
    /// no run holds `index`.
    pub(crate) fn tab_run(&self, index: usize, cx: &gpui::App) -> Vec<usize> {
        if cx.global::<Config>().tab_bar_position != crate::core::config::TabBarPosition::Left {
            return self.visible_tab_indices();
        }
        let keys = self.sidebar_group_keys(cx);
        sidebar_sections(&keys, &self.sidebar_groups)
            .into_iter()
            .map(|s| s.tabs)
            .find(|tabs| tabs.contains(&index))
            .unwrap_or_default()
            .into_iter()
            .filter(|&i| self.tabs[i].subagent_of.is_none())
            .collect()
    }

    pub(crate) fn activate_visual(
        &mut self,
        n: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(&i) = self.visual_tab_order(cx).get(n) {
            self.activate(i, window, cx);
        }
    }

    /// Where a tab about to be spawned in `cwd` goes.
    ///
    /// A tab spawned from one kept in a pinned group joins it, before the cwd
    /// is consulted at all — the cwd says nothing about a group the user
    /// stated by hand. Every caller here spawns from the active tab (the ones
    /// that start from a named tab activate it first), so that is the one to
    /// inherit from. Without this, ⌘T inside a folded group would draw
    /// nothing but the header's count going up by one.
    ///
    /// Otherwise a cwd inside a pinned folder joins that folder's group, and
    /// the auto group is seeded from the repo cache when its probe for that
    /// directory has already landed. A tab's auto group otherwise starts
    /// empty and only fills in once its shell has reported a cwd, which parks
    /// every new tab in Ungrouped at the bottom of the sidebar until then; a
    /// tab spawned from one already in a repo inherits a warm cache, so this
    /// lands it in its group on the first frame.
    pub(crate) fn spawn_group(&self, cwd: Option<&Path>, cx: &gpui::App) -> SpawnPlace {
        // A child terminal draws no row: a tab opened while it is on screen
        // inherits the group of the session it hangs under.
        let anchor = self
            .active_session_row()
            .map(|(index, _)| index)
            .unwrap_or(self.active);
        let kept = self
            .tabs
            .get(anchor)
            .and_then(|t| t.group.get())
            .filter(|g| self.sidebar_groups.contains(*g));
        let known = cwd.and_then(|cwd| {
            let host = self
                .window_workspace(cx)
                .as_ref()
                .map_or(crate::ui::host_ops::HostId::LOCAL, |ws| ws.target.host_id());
            cx.try_global::<GitStatusCache>()?.known_repo_for(host, cwd)
        });
        let entered = cwd.and_then(|cwd| {
            let home = known.clone().flatten();
            self.sidebar_groups.folder_for(Some(cwd), home.as_deref())
        });
        SpawnPlace {
            group: kept.or(entered),
            auto: auto_key(None, known),
        }
    }
}

/// A header that can be picked up, and which of the two orders it belongs to.
#[derive(Clone, Copy)]
enum HeaderSlot {
    /// Slot `n` among the pinned headers, above the divider.
    Pinned(usize),
    /// Slot `n` among the auto headers, below it.
    Auto(usize),
}

/// One item of a group header's menu, acting on the app when it is chosen.
fn menu_item(
    label: L10nKey,
    app: &gpui::WeakEntity<Tty7App>,
    act: impl Fn(&mut Tty7App, &mut Window, &mut Context<Tty7App>) + 'static,
) -> PopupMenuItem {
    let app = app.clone();
    PopupMenuItem::new(t(label)).on_click(move |_, window, cx| {
        let _ = app.update(cx, |this, cx| act(this, window, cx));
    })
}

/// The shared branch's diff used to be a click target on the header's
/// counts. The header now carries no git text, so the same overlay opens
/// from the group's menu.
fn group_diff_item(
    menu: gpui_component::menu::PopupMenu,
    diff: Option<GroupDiff>,
    app: &gpui::WeakEntity<Tty7App>,
) -> gpui_component::menu::PopupMenu {
    let Some(diff) = diff else {
        return menu;
    };
    menu.item(menu_item(
        L10nKey::SidebarGroupDiff,
        app,
        move |this, window, cx| {
            if !diff.rows.contains(&this.active)
                && let Some(&first) = diff.rows.first()
            {
                this.activate(first, window, cx);
            }
            this.toggle_diff_overlay(diff.host, diff.cwd.clone(), window, cx);
        },
    ))
    .separator()
}

/// A pinned group's header menu. Everything about a kept group is the
/// user's to change: its name, the folder it keeps, and whether it is kept at
/// all. Deleting closes nothing — its tabs go back to auto grouping.
///
/// "Set Folder…" asks the system picker, which browses this computer, so it
/// is only offered for a workspace on it; "Use Current Tab's Folder" works
/// anywhere, since the tab's cwd is on the workspace's own host.
fn pinned_header_menu(
    menu: gpui_component::menu::PopupMenu,
    id: GroupId,
    has_folder: bool,
    local: bool,
    diff: Option<GroupDiff>,
    app: &gpui::WeakEntity<Tty7App>,
    window: &Window,
    cx: &gpui::App,
) -> gpui_component::menu::PopupMenu {
    let current = app
        .upgrade()
        .and_then(|a| a.read(cx).active_tab_folder(window, cx));
    let mut menu = menu.min_w(px(200.));
    menu = group_diff_item(menu, diff, app);
    menu = menu.item(menu_item(
        L10nKey::SidebarRenameGroup,
        app,
        move |this, w, cx| this.start_group_rename(id, w, cx),
    ));
    if local {
        menu = menu.item(menu_item(
            L10nKey::SidebarSetGroupFolder,
            app,
            move |this, _, cx| this.pick_group_folder(id, cx),
        ));
    }
    menu = menu.item(
        menu_item(
            L10nKey::SidebarUseCurrentTabFolder,
            app,
            move |this, w, cx| {
                if let Some(folder) = this.active_tab_folder(w, cx) {
                    this.set_group_folder(id, Some(folder), cx);
                }
            },
        )
        .disabled(current.is_none()),
    );
    if has_folder {
        menu = menu.item(menu_item(
            L10nKey::SidebarClearGroupFolder,
            app,
            move |this, _, cx| this.set_group_folder(id, None, cx),
        ));
    }
    menu = menu
        .separator()
        .item(menu_item(
            L10nKey::SidebarGroupNewTab,
            app,
            move |this, w, cx| this.new_tab_in_group(GroupKey::Pinned(id), w, cx),
        ))
        .separator();
    if has_folder {
        menu = menu.item(menu_item(
            L10nKey::SidebarUnpinGroup,
            app,
            move |this, _, cx| this.delete_group(id, cx),
        ));
    }
    menu.item(menu_item(
        L10nKey::SidebarDeleteGroup,
        app,
        move |this, _, cx| this.delete_group(id, cx),
    ))
}

/// An auto group's header menu: pin it, or open a tab in it. Nothing else —
/// an auto group is derived, so there is nothing about it to edit until it
/// is pinned, and pinning is always an explicit act.
fn auto_header_menu(
    menu: gpui_component::menu::PopupMenu,
    key: AutoKey,
    diff: Option<GroupDiff>,
    app: &gpui::WeakEntity<Tty7App>,
) -> gpui_component::menu::PopupMenu {
    let pin = key.clone();
    let mut menu = menu.min_w(px(200.));
    menu = group_diff_item(menu, diff, app);
    menu = menu.item(menu_item(
        L10nKey::SidebarPinGroup,
        app,
        move |this, _, cx| this.pin_auto_group(pin.clone(), cx),
    ));
    // A host group has no directory to open a tab in, and no way to open a
    // shell on the host that would not guess at how the others got there.
    if let AutoKey::Repo(_) = &key {
        menu = menu.item(menu_item(
            L10nKey::SidebarGroupNewTab,
            app,
            move |this, w, cx| this.new_tab_in_group(GroupKey::Auto(key.clone()), w, cx),
        ));
    }
    menu
}

/// Where a tab about to be spawned goes, worked out before it exists — see
/// [`Tty7App::spawn_group`].
pub(crate) struct SpawnPlace {
    group: Option<GroupId>,
    auto: Option<Option<AutoKey>>,
}

impl SpawnPlace {
    /// Seed the auto group with SSH host `host`, for a tab dialling a machine
    /// whose pane has not reported its remote context yet.
    pub(crate) fn on_host(mut self, host: Option<String>) -> Self {
        if let Some(auto) = auto_key(host.as_deref(), None) {
            self.auto = Some(auto);
        }
        self
    }

    /// Put `tab` where this says.
    pub(crate) fn seat(&self, tab: &Tab) {
        if let Some(id) = self.group {
            tab.group.set(Some(id));
        }
        if let Some(auto) = &self.auto {
            *tab.auto_group.borrow_mut() = auto.clone();
        }
    }
}

/// The host an SSH pane is on, when it is one.
///
/// A native SSH pane and a shell that has ssh'd onward from a local prompt
/// are grouped alike, by the target they name: in neither case does a `Host`
/// of ours reach the far side, so neither has a repo to probe — the first
/// reports a remote cwd that names nothing here, the second only the local
/// directory the `ssh` was typed in, which says nothing about where its shell
/// now is. The host is the one thing about either that is certain. A WSL pane
/// is not an SSH one: its distro is on this machine, and it keeps the group it
/// had.
fn ssh_host(remote: Option<&crate::daemon::protocol::RemoteContext>) -> Option<String> {
    use crate::daemon::protocol::RemoteKind;
    remote
        .filter(|r| matches!(r.kind, RemoteKind::Ssh | RemoteKind::NativeSsh))
        .map(|r| r.target.clone())
}

#[derive(Debug, PartialEq)]
struct Section {
    key: Option<GroupKey>,
    name: Option<String>,
    tabs: Vec<usize>,
}

impl Section {
    fn pinned(&self) -> Option<GroupId> {
        self.key.as_ref().and_then(GroupKey::pinned)
    }
}

/// How far to move the sidebar's scroll offset so a newly active row shows.
/// A row with any part in view stays put — clicking a row must not move the
/// list under the pointer; one out of view comes in at the nearest edge.
/// `lead` is what sits on top of the row and belongs with it — its group's
/// header, for the first row — so a row coming in from above brings the
/// name of the group it is in, not just itself.
fn reveal_shift(row: (Pixels, Pixels), lead: Pixels, view: (Pixels, Pixels)) -> Pixels {
    let ((top, bottom), (view_top, view_bottom)) = (row, view);
    if bottom <= view_top {
        view_top - (top - lead)
    } else if top >= view_bottom {
        view_bottom - bottom
    } else {
        px(0.)
    }
}

/// The sidebar's sections, top to bottom: every pinned group in the user's
/// order — an empty one too, since a kept group stays until it is deleted —
/// then the auto groups in the order their first tab appears, then
/// Ungrouped.
///
/// Ungrouped only draws a header beside other groups below the divider. With
/// no auto group to set it apart from — grouping off, or nothing resolved
/// yet — it is just the list, and a header over the whole of it would be a
/// label on nothing. The same goes for a sidebar with no groups at all, which
/// comes out as one headerless section holding every tab.
fn sidebar_sections(keys: &[Option<GroupKey>], groups: &WorkspaceGroups) -> Vec<Section> {
    let members = |key: &GroupKey| -> Vec<usize> {
        (0..keys.len())
            .filter(|&i| keys[i].as_ref() == Some(key))
            .collect()
    };
    let mut auto_order: Vec<&AutoKey> = Vec::new();
    for k in keys.iter().flatten().filter_map(GroupKey::auto) {
        if !auto_order.contains(&k) {
            auto_order.push(k);
        }
    }
    let rest: Vec<usize> = (0..keys.len()).filter(|&i| keys[i].is_none()).collect();
    if groups.pinned.is_empty() && auto_order.is_empty() {
        return vec![Section {
            key: None,
            name: None,
            tabs: rest,
        }];
    }
    let pinned = pinned_names(&groups.pinned);
    let auto = auto_names(&auto_order);
    let mut sections: Vec<Section> = groups
        .pinned
        .iter()
        .zip(pinned)
        .map(|(g, name)| {
            let key = GroupKey::Pinned(g.id);
            Section {
                tabs: members(&key),
                key: Some(key),
                name: Some(name),
            }
        })
        .collect();
    sections.extend(auto_order.iter().zip(auto).map(|(k, name)| {
        let key = GroupKey::Auto((*k).clone());
        Section {
            tabs: members(&key),
            key: Some(key),
            name: Some(name),
        }
    }));
    if !rest.is_empty() {
        sections.push(Section {
            key: None,
            name: (!auto_order.is_empty()).then(|| t(L10nKey::SidebarUngroupedGroup).to_string()),
            tabs: rest,
        });
    }
    sections
}

/// A row of the tab menu's "Move to Group".
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MoveTarget {
    pub key: GroupKey,
    pub name: String,
    pub checked: bool,
}

/// Every group the sidebar draws, in its order — pinned and auto alike —
/// with the one tab `index` is in checked.
pub(crate) fn move_targets(
    keys: &[Option<GroupKey>],
    groups: &WorkspaceGroups,
    index: usize,
) -> Vec<MoveTarget> {
    let here = keys.get(index).cloned().flatten();
    sidebar_sections(keys, groups)
        .into_iter()
        .filter_map(|s| {
            let key = s.key?;
            Some(MoveTarget {
                checked: here.as_ref() == Some(&key),
                name: s.name.expect("a section with a key has a header"),
                key,
            })
        })
        .collect()
}

fn reordered_rows(
    keys: &[Option<GroupKey>],
    groups: &WorkspaceGroups,
    group: &Option<GroupKey>,
    visible: &[usize],
    from: usize,
    to: usize,
) -> Option<Vec<usize>> {
    let (&moved, &anchor) = (visible.get(from)?, visible.get(to)?);
    if moved == anchor {
        return None;
    }
    let mut members: Vec<usize> = (0..keys.len()).filter(|&i| keys[i] == *group).collect();
    members.retain(|&i| i != moved);
    let at = members.iter().position(|&i| i == anchor)? + usize::from(to > from);
    members.insert(at, moved);

    let mut out: Vec<usize> = Vec::with_capacity(keys.len());
    for g in sidebar_sections(keys, groups).iter().map(|s| &s.key) {
        if g == group {
            out.extend_from_slice(&members);
        } else {
            out.extend((0..keys.len()).filter(|&i| keys[i] == *g));
        }
    }
    Some(out)
}

/// The tab order that moves auto group `from` to where auto group `to` is.
///
/// Auto groups are ordered by where their first tab sits, so moving one is
/// moving its tabs. Pinned groups keep an order of their own and take no part:
/// their tabs follow the auto groups' here, where they draw no differently.
fn regrouped_order(keys: &[Option<GroupKey>], from: &AutoKey, to: &AutoKey) -> Option<Vec<usize>> {
    if from == to {
        return None;
    }
    let mut order: Vec<&AutoKey> = Vec::new();
    for k in keys.iter().flatten().filter_map(GroupKey::auto) {
        if !order.contains(&k) {
            order.push(k);
        }
    }
    let fi = order.iter().position(|g| *g == from)?;
    let ti = order.iter().position(|g| *g == to)?;
    let moved = order.remove(fi);
    order.insert(ti, moved);

    let auto_of = |i: usize| keys[i].as_ref().and_then(GroupKey::auto);
    let mut out: Vec<usize> = Vec::with_capacity(keys.len());
    for g in &order {
        out.extend((0..keys.len()).filter(|&i| auto_of(i) == Some(*g)));
    }
    out.extend((0..keys.len()).filter(|&i| auto_of(i).is_none()));
    Some(out)
}

/// The order of all pinned groups after the header in visible slot `from` is
/// dropped on slot `to`, as indices into `all`. `shown` is the pinned groups
/// on screen, in order — a search can hide some, and those keep their places.
fn reordered_pinned(
    all: &[GroupId],
    shown: &[GroupId],
    from: usize,
    to: usize,
) -> Option<Vec<usize>> {
    let (&moved, &anchor) = (shown.get(from)?, shown.get(to)?);
    if moved == anchor {
        return None;
    }
    let mut order: Vec<GroupId> = all.to_vec();
    order.retain(|g| *g != moved);
    let at = order.iter().position(|g| *g == anchor)? + usize::from(to > from);
    order.insert(at, moved);
    order
        .iter()
        .map(|g| all.iter().position(|a| a == g))
        .collect()
}

/// Where a click on a tab's diff counts opens the overlay: the focused pane's
/// repo.
fn git_click(
    tab: &Tab,
    window: &Window,
    cx: &gpui::App,
) -> Option<(crate::ui::host_ops::HostId, PathBuf)> {
    tab.pane.focused_or_first(window, cx).and_then(|leaf| {
        let view = leaf.read(cx);
        let cwd = view.git_status_cwd()?.to_path_buf();
        Some((view.host_id(), cwd))
    })
}

/// The last segment of a directory: what a row's second line shows. A drive
/// root names itself (`d:`); only `/` has no segment and names nothing, so the
/// row says only its title.
fn last_segment(cwd: &str) -> Option<String> {
    cwd.split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .next_back()
        .map(str::to_string)
}

#[cfg(test)]
mod fold_tests {
    use super::*;
    use crate::ui::app::test_window::harness_with_tabs;
    use gpui::TestAppContext;

    /// Runs a fold animation out before the test asserts on its end state.
    /// A plain `run_until_parked` can return while the animation clock is
    /// still mid-turn, and the turn now takes MOVE to open.
    fn settle_fold(vcx: &mut gpui::VisualTestContext) {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(MOVE_MS + 32));
        vcx.run_until_parked();
    }

    /// Clicking the default group's header — the one carrying the process's
    /// group name (e.g. "Nova") — folds and unfolds its rows, the same way a
    /// named group's header does.
    #[gpui::test]
    fn clicking_the_default_group_header_toggles_its_fold(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();

        let center = vcx
            .debug_bounds("sidebar-default-group")
            .expect("the default group's header is drawn")
            .center();
        vcx.simulate_mouse_move(center, None, gpui::Modifiers::none());
        vcx.simulate_mouse_down(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_up(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        settle_fold(&mut vcx);

        app.update(&mut vcx, |app, _| {
            assert!(
                app.sidebar_groups.ungrouped_collapsed,
                "clicking the header folds the group"
            );
            assert!(!drawn(app, 0) && !drawn(app, 1), "its rows are gone");
        });

        let center = vcx
            .debug_bounds("sidebar-default-group")
            .expect("the header stays drawn while folded")
            .center();
        vcx.simulate_mouse_move(center, None, gpui::Modifiers::none());
        vcx.simulate_mouse_down(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_up(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        settle_fold(&mut vcx);

        app.update(&mut vcx, |app, _| {
            assert!(
                !app.sidebar_groups.ungrouped_collapsed,
                "clicking again unfolds the group"
            );
            assert!(drawn(app, 0) && drawn(app, 1), "its rows are back");
        });
    }

    /// The fold arrow on the default header folds once. It calls
    /// `stop_propagation`, so the header's own click must not run on top of
    /// it and flip the fold straight back.
    #[gpui::test]
    fn clicking_the_default_group_fold_arrow_toggles_exactly_once(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();

        let center = vcx
            .debug_bounds("sidebar-section-fold")
            .expect("the fold arrow is drawn")
            .center();
        vcx.simulate_mouse_move(center, None, gpui::Modifiers::none());
        vcx.simulate_mouse_down(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_up(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        settle_fold(&mut vcx);

        app.update(&mut vcx, |app, _| {
            assert!(
                app.sidebar_groups.ungrouped_collapsed,
                "one click on the arrow folds the group"
            );
            assert!(!drawn(app, 0) && !drawn(app, 1), "its rows are gone");
        });
    }

    /// With every tab filed in a group there are no ungrouped rows under the
    /// default header, so clicking it must not pre-fold the next tab that
    /// lands there.
    #[gpui::test]
    fn clicking_the_default_group_header_does_nothing_without_ungrouped_rows(
        cx: &mut TestAppContext,
    ) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update(&mut vcx, |app, cx| {
            let id = label(app, "Work", cx);
            for i in 0..2 {
                app.tabs[i].group.set(Some(id));
            }
            cx.notify();
        });
        vcx.run_until_parked();

        assert!(
            vcx.debug_bounds("sidebar-section-fold").is_none(),
            "there is nothing to fold, so the arrow is not drawn"
        );
        let center = vcx
            .debug_bounds("sidebar-default-group")
            .expect("the default group's header is drawn")
            .center();
        vcx.simulate_mouse_move(center, None, gpui::Modifiers::none());
        vcx.simulate_mouse_down(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_up(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        settle_fold(&mut vcx);

        app.update(&mut vcx, |app, _| {
            assert!(
                !app.sidebar_groups.ungrouped_collapsed,
                "clicking leaves the fold untouched"
            );
        });
    }

    /// When the ungrouped rows draw their own "Ungrouped" header, the default
    /// header above them is not their fold control any more: clicking it must
    /// not flip a fold it shows no state for.
    #[gpui::test]
    fn clicking_the_default_group_header_does_nothing_once_ungrouped_has_its_own(
        cx: &mut TestAppContext,
    ) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update(&mut vcx, |app, cx| {
            *app.tabs[1].auto_group.borrow_mut() = Some(AutoKey::Repo(PathBuf::from("/w/r")));
            cx.notify();
        });
        vcx.run_until_parked();

        let center = vcx
            .debug_bounds("sidebar-default-group")
            .expect("the default group's header is drawn")
            .center();
        vcx.simulate_mouse_move(center, None, gpui::Modifiers::none());
        vcx.simulate_mouse_down(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_up(center, gpui::MouseButton::Left, gpui::Modifiers::none());
        settle_fold(&mut vcx);

        app.update(&mut vcx, |app, _| {
            assert!(
                !app.sidebar_groups.ungrouped_collapsed,
                "the fold stays where the Ungrouped header left it"
            );
            assert!(drawn(app, 0), "the ungrouped row is still there");
        });
    }

    /// A row's second line is the last segment of its directory: the one part
    /// of a path that names where the session runs.
    #[test]
    fn a_directory_is_named_by_its_last_segment() {
        for (cwd, want) in [
            ("d:/c/ddd/xxx", Some("xxx")),
            ("d:/c/ddd/xxx/", Some("xxx")),
            ("d:\\c\\ddd\\xxx\\", Some("xxx")),
            ("d:/", Some("d:")),
            ("/", None),
            ("", None),
        ] {
            assert_eq!(last_segment(cwd).as_deref(), want, "{cwd:?}");
        }
    }

    #[gpui::test]
    fn sidebar_titles_follow_live_directories_and_keep_manual_names(cx: &mut TestAppContext) {
        use crate::daemon::protocol::DaemonMsg;
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        for (stream, path) in streams.iter_mut().zip(["d:/ddd/xxx", "d:/eee/xxx"]) {
            DaemonMsg::Cwd(PathBuf::from(path)).encode(stream).unwrap();
        }
        // Cwd arrives through the real daemon reader, independently of the UI loop.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if app.update_in(&mut vcx, |app, window, cx| {
                let titles = app.sidebar_titles(window, cx);
                // No task title yet: each row is named after its directory.
                titles[0].0 == "xxx" && titles[1].0 == "xxx"
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "cwd did not reach sidebar titles"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(
                app.sidebar_titles(window, cx)[0].2.as_deref(),
                Some("d:/ddd/xxx")
            );
            // The second line names the project, even when the title does too.
            assert_eq!(app.sidebar_titles(window, cx)[0].1.as_deref(), Some("xxx"));
            app.tabs[1].name = Some("manual".into());
            let titles = app.sidebar_titles(window, cx);
            assert_eq!(titles[0].0, "xxx");
            // A named row keeps its name and moves the directory down a line.
            assert_eq!(titles[1].0, "manual");
            assert_eq!(titles[1].1.as_deref(), Some("xxx"));
            assert_eq!(titles[0].1.as_deref(), Some("xxx"));
            app.tabs[1].name = None;
            assert_eq!(app.sidebar_titles(window, cx)[0].0, "xxx");
            assert_eq!(app.sidebar_titles(window, cx)[0].1.as_deref(), Some("xxx"));
            app.tabs.pop();
            assert_eq!(app.sidebar_titles(window, cx)[0].0, "xxx");
        });
    }

    #[gpui::test]
    fn sidebar_without_cwd_keeps_the_existing_label(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.tabs[0].name = Some("build".into());
            let titles = app.sidebar_titles(window, cx);
            assert_eq!(titles[0].0, "build");
            // No directory: nothing to put under the name.
            assert_eq!(titles[0].1, None);
            app.tabs[0].name = None;
            let old = app.full_tab_label(&app.tabs[0], Some(window), cx).unwrap();
            let titles = app.sidebar_titles(window, cx);
            assert_eq!(titles[0].0, old);
            assert_eq!(titles[0].1, None);
        });
    }

    /// The drawn height of every session row, in tab order.
    fn row_heights(app: &Tty7App) -> Vec<f32> {
        app.sidebar_slots
            .borrow()
            .iter()
            .map(|bounds| bounds.size.height.as_f32())
            .collect()
    }

    /// Naming a row adds its directory line without moving it: every session
    /// row is one height, so the list does not shift when a title arrives.
    #[gpui::test]
    fn naming_a_row_does_not_move_the_list(cx: &mut TestAppContext) {
        use crate::daemon::protocol::DaemonMsg;
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        for (stream, path) in streams.iter_mut().zip(["d:/ddd/xxx", "d:/eee/xxx"]) {
            DaemonMsg::Cwd(PathBuf::from(path)).encode(stream).unwrap();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            // Wait for the directory itself, not just for a row without a
            // second line: a tab with no cwd yet has neither.
            if app.update_in(&mut vcx, |app, window, cx| {
                let titles = app.sidebar_titles(window, cx);
                titles[0].0 == "xxx" && titles[1].0 == "xxx"
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "cwd did not reach the sidebar"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update(&mut vcx, |_, cx| cx.notify());
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(row_heights(app), vec![ROW_HEIGHT_SESSION; 2]);
        });

        // A name sits above the directory, in the same box.
        app.update(&mut vcx, |app, cx| {
            app.tabs[0].name = Some("api".into());
            cx.notify();
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.sidebar_titles(window, cx)[0].1.as_deref(), Some("xxx"));
        });
        app.update(&mut vcx, |app, _| {
            assert_eq!(row_heights(app), vec![ROW_HEIGHT_SESSION; 2]);
        });
    }

    /// Bounds a row registered for itself while it was on screen. A folded
    /// row leaves the default rectangle behind, and that is what stops a pane
    /// being dropped into a group that is shut.
    fn drawn(app: &Tty7App, i: usize) -> bool {
        app.sidebar_slots.borrow()[i].size.height > px(0.)
    }

    /// Put tab `i` in a directory and tell the cache that directory is in the
    /// repo `root`, whose home is `home` — the same as `root` unless the
    /// checkout is a linked worktree. Both halves are needed: the sidebar
    /// reads the tab's cwd and looks it up in the cache, and either one
    /// missing makes it return "no decision", which would leave every group
    /// below untouched and every assertion about moving vacuous.
    fn plant(app: &Tty7App, i: usize, cwd: &str, root: &str, home: &str, cx: &mut gpui::App) {
        use crate::terminal::git_status::{GitStatusCache, RepoSnapshot};
        use crate::ui::host_ops::HostId;

        let cwd = PathBuf::from(cwd);
        let leaf = app.tabs[i].pane.first_leaf().expect("test tab has a pane");
        leaf.terminal()
            .expect("test pane is a terminal")
            .update(cx, |view, _| {
                view.set_git_status_cwd_for_test(Some(cwd.clone()))
            });
        cx.update_global::<GitStatusCache, _>(|cache, _| {
            cache.finish_probe(
                HostId::LOCAL,
                &cwd,
                Some(RepoSnapshot {
                    root: PathBuf::from(root),
                    home: PathBuf::from(home),
                    branch: "main".into(),
                    counts: Some((0, 0)),
                }),
            );
        });
    }

    fn plant_repo(app: &Tty7App, i: usize, cwd: &str, root: &str, cx: &mut gpui::App) {
        plant(app, i, cwd, root, root, cx);
    }

    /// Put tab `i` somewhere the cache knows is in no repo at all.
    fn plant_plain(app: &Tty7App, i: usize, cwd: &str, cx: &mut gpui::App) {
        use crate::terminal::git_status::GitStatusCache;
        use crate::ui::host_ops::HostId;

        let cwd = PathBuf::from(cwd);
        let leaf = app.tabs[i].pane.first_leaf().expect("test tab has a pane");
        leaf.terminal()
            .expect("test pane is a terminal")
            .update(cx, |view, _| {
                view.set_git_status_cwd_for_test(Some(cwd.clone()))
            });
        cx.update_global::<GitStatusCache, _>(|cache, _| {
            cache.finish_probe(HostId::LOCAL, &cwd, None);
        });
    }

    fn repo(s: &str) -> Option<GroupKey> {
        Some(GroupKey::Auto(AutoKey::Repo(PathBuf::from(s))))
    }

    /// Pin a label group called `name`, answering its id.
    fn label(app: &mut Tty7App, name: &str, cx: &mut Context<Tty7App>) -> GroupId {
        let group = PinnedGroup::label(name);
        let id = group.id;
        app.edit_groups(cx, |groups| groups.pinned.push(group));
        id
    }

    /// Pin `folder`, answering the group's id.
    fn folder(app: &mut Tty7App, folder: &str, cx: &mut Context<Tty7App>) -> GroupId {
        app.pin_folder(PathBuf::from(folder), cx);
        app.sidebar_groups
            .pinned
            .iter()
            .find(|g| g.folder.as_deref() == Some(folder))
            .expect("just pinned")
            .id
    }

    /// Rule 1. A tab kept in a pinned group is not the probe's to move:
    /// without this the cwd would drag a hand-placed tab back into its repo
    /// on the very next frame, and no amount of clicking would keep it where
    /// it was put.
    ///
    /// Tab 1 is the control. It is kept nowhere, so the same probe that must
    /// leave tab 0 alone has to file tab 1 — otherwise this test would pass
    /// just as well with the probe switched off entirely.
    #[gpui::test]
    fn a_probe_files_an_auto_tab_and_never_a_pinned_one(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        let work = app.update(&mut vcx, |app, cx| {
            let work = label(app, "work", cx);
            app.set_tab_group(0, Some(work), cx);
            for i in 0..2 {
                plant_repo(app, i, "/w/probed/sub", "/w/probed", cx);
            }
            cx.notify();
            work
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            let keys = app.sidebar_group_keys(cx);
            assert_eq!(
                keys[0],
                Some(GroupKey::Pinned(work)),
                "the pinned group survived a probe that had a real answer"
            );
            assert_eq!(
                keys[1],
                repo("/w/probed"),
                "and that same probe did file the tab that was kept nowhere"
            );
        });
    }

    /// Dropping a tab below the divider is the way out of a pinned group: the
    /// cwd decides again.
    #[gpui::test]
    fn a_tab_handed_back_to_auto_follows_its_cwd_again(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        let (work, dragged) = app.update(&mut vcx, |app, cx| {
            plant_repo(app, 0, "/w/probed/sub", "/w/probed", cx);
            let work = label(app, "work", cx);
            app.set_tab_group(0, Some(work), cx);
            (work, app.tabs[0].tree_id.get())
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, cx| {
            assert_eq!(app.sidebar_group_keys(cx)[0], Some(GroupKey::Pinned(work)));
        });

        app.update(&mut vcx, |app, cx| {
            app.regroup_tab(dragged, reorder::Regroup::ToAuto, cx)
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            assert_eq!(
                app.sidebar_group_keys(cx)[0],
                repo("/w/probed"),
                "dropped below the divider, so the probe takes the tab back"
            );
        });
    }

    /// A drag is several frames long, so the tab it is carrying is named by
    /// id. Were it an index, any tab closing before the drop — in another
    /// window on the same workspace, or by a shell exiting — would shift it,
    /// and the drop would land on whichever tab slid into that slot.
    #[gpui::test]
    fn a_drop_finds_its_tab_after_the_indexes_shift(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);

        let dragged = app.update(&mut vcx, |app, _| app.tabs[2].tree_id.get());
        let work = app.update_in(&mut vcx, |app, window, cx| {
            let work = label(app, "work", cx);
            app.close_tab(0, window, cx);
            app.regroup_tab(dragged, reorder::Regroup::Into(work), cx);
            work
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            let moved = app
                .tabs
                .iter()
                .find(|t| t.tree_id.get() == dragged)
                .expect("the dragged tab is still open");
            assert_eq!(
                moved.group.get(),
                Some(work),
                "the tab that was picked up is the tab that moved"
            );
            assert!(
                app.tabs
                    .iter()
                    .filter(|t| t.tree_id.get() != dragged)
                    .all(|t| t.group.get().is_none()),
                "and no bystander was regrouped in its place"
            );
        });
    }

    /// ⌘T inside a pinned group has to land in it. Otherwise the new tab
    /// goes wherever its cwd says, and if the group it was opened from is
    /// folded, the only thing that happens on screen is the header's count
    /// going up by one — the symptom #804 fixed for repo groups.
    #[gpui::test]
    fn a_tab_spawned_inside_a_pinned_group_joins_it(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        let work = app.update(&mut vcx, |app, cx| {
            // A probe that would send the tab somewhere else if it were
            // consulted, so this cannot pass by there being no answer.
            plant_repo(app, 0, "/w/probed/sub", "/w/probed", cx);
            let work = label(app, "work", cx);
            app.set_tab_group(0, Some(work), cx);
            app.active = 0;
            work
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            let place = app.spawn_group(Some(&PathBuf::from("/w/probed/sub")), cx);
            assert_eq!(
                place.group,
                Some(work),
                "the pinned group is inherited ahead of anything the cwd says"
            );
        });

        app.update(&mut vcx, |app, cx| app.set_tab_group(0, None, cx));
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            let place = app.spawn_group(Some(&PathBuf::from("/w/probed/sub")), cx);
            assert_eq!(place.group, None, "with nothing kept, nothing inherited");
            assert_eq!(
                place.auto,
                Some(Some(AutoKey::Repo(PathBuf::from("/w/probed")))),
                "and the cwd seeds the auto group from the warm cache"
            );
        });
    }

    /// ⌘T from an SSH tab dials the same host, and the new tab is filed
    /// under that host before its pane has reported where it is — not in
    /// Ungrouped, which is where the local shell it used to open landed.
    #[gpui::test]
    fn a_tab_dialling_a_host_is_filed_under_it(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update(&mut vcx, |app, cx| {
            let place = app.spawn_group(None, cx).on_host(Some("hermes_ali".into()));
            assert_eq!(
                place.auto,
                Some(Some(AutoKey::SshHost("hermes_ali".into())))
            );
            let place = app.spawn_group(None, cx).on_host(None);
            assert_eq!(place.auto, None, "no host, no opinion");
        });
    }

    /// A tab opened in a pinned folder is filed there before its shell has
    /// said a word — from the cwd it was opened in.
    #[gpui::test]
    fn a_tab_spawned_in_a_pinned_folder_joins_it(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update(&mut vcx, |app, cx| {
            let tty7 = folder(app, "/w/tty7", cx);
            let place = app.spawn_group(Some(&PathBuf::from("/w/tty7/src")), cx);
            assert_eq!(place.group, Some(tty7));
            let place = app.spawn_group(Some(&PathBuf::from("/w/else")), cx);
            assert_eq!(place.group, None);
        });
    }

    /// A rename lands on the group itself: its tabs point at it by id, so
    /// nothing about them has to change.
    #[gpui::test]
    fn renaming_a_group_keeps_its_tabs_in_it(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        let work = app.update_in(&mut vcx, |app, window, cx| {
            let work = label(app, "work", cx);
            app.set_tab_group(0, Some(work), cx);
            app.set_tab_group(1, Some(work), cx);
            app.start_group_rename(work, window, cx);
            app.group_rename
                .as_ref()
                .expect("the box is up")
                .input
                .update(cx, |state, cx| state.set_value("urgent", window, cx));
            app.commit_group_rename(window, cx);
            work
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            assert_eq!(app.pinned_group_names(), vec![(work, "urgent".to_string())]);
            assert!(app.tabs.iter().all(|t| t.group.get() == Some(work)));
        });
    }

    /// Clearing the box and dismissing it must not leave a label group with
    /// no name to draw; a folder group, which has its folder's name to fall
    /// back on, goes back to reading it.
    #[gpui::test]
    fn a_blank_rename_keeps_a_label_and_resets_a_folder(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update_in(&mut vcx, |app, window, cx| {
            let work = label(app, "work", cx);
            let tty7 = folder(app, "/w/tty7", cx);
            app.edit_groups(cx, |groups| {
                groups.get_mut(tty7).expect("pinned").name = Some("mine".into())
            });
            for id in [work, tty7] {
                app.start_group_rename(id, window, cx);
                app.group_rename
                    .as_ref()
                    .expect("the box is up")
                    .input
                    .update(cx, |state, cx| state.set_value("   ", window, cx));
                app.commit_group_rename(window, cx);
            }
            assert_eq!(
                app.pinned_group_names(),
                vec![(work, "work".to_string()), (tty7, "tty7".to_string())],
                "the label kept its name; the folder went back to its own"
            );
        });
    }

    /// Two new groups get two names out of the pool: a duplicate header
    /// would be two groups nobody could tell apart.
    #[gpui::test]
    fn a_second_new_group_does_not_land_on_the_first(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update_in(&mut vcx, |app, window, cx| {
            app.new_empty_group(window, cx);
            app.new_empty_group(window, cx);
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            let names = app.pinned_group_names();
            assert_eq!(names.len(), 2, "both groups were created");
            assert_ne!(names[0].1, names[1].1);
        });
    }

    /// "New Group" creates a group at the default group's level with a name
    /// out of the same pool: no placeholder to dismiss, no box to fill in.
    #[gpui::test]
    fn a_new_group_is_named_on_creation(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update_in(&mut vcx, |app, window, cx| {
            app.new_empty_group(window, cx);
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            let names = app.pinned_group_names();
            assert_eq!(names.len(), 1, "the group exists without a rename box");
            assert!(app.group_rename.is_none(), "no box is left open");
            assert!(
                DEFAULT_GROUP_NAMES.contains(&names[0].1.as_str()),
                "{} reads like a peer of the default group",
                names[0].1
            );
            assert_ne!(names[0].1, default_group_name().to_string());
        });
    }

    /// A tab filed by the new-group command belongs to the named group from
    /// the start; clicking away cannot take either away.
    #[gpui::test]
    fn a_tab_filed_in_a_new_group_stays_there(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update_in(&mut vcx, |app, window, cx| {
            app.new_tab_group(0, window, cx);
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            let names = app.pinned_group_names();
            assert_eq!(names.len(), 1);
            assert_eq!(app.tabs[0].group.get(), Some(names[0].0));
        });
    }

    /// A generated name is a starting point: the header still renames.
    #[gpui::test]
    fn a_new_group_can_be_renamed_from_its_header(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update_in(&mut vcx, |app, window, cx| {
            app.new_empty_group(window, cx);
            let id = app.pinned_group_names()[0].0;
            app.start_group_rename(id, window, cx);
            app.group_rename
                .as_ref()
                .expect("the box is up")
                .input
                .update(cx, |state, cx| state.set_value("work", window, cx));
            app.commit_group_rename(window, cx);
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            let names = app.pinned_group_names();
            assert_eq!(names.len(), 1);
            assert_eq!(names[0].1, "work");
        });
    }

    /// "Auto grouping off" hides the groups the sidebar works out, and
    /// Ungrouped's header with them — but a pinned group is the user's, and
    /// still stands.
    #[gpui::test]
    fn auto_grouping_off_hides_auto_groups_and_keeps_pinned_ones(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);

        let work = app.update(&mut vcx, |app, cx| {
            let work = label(app, "work", cx);
            app.set_tab_group(0, Some(work), cx);
            plant_repo(app, 1, "/w/alpha", "/w/alpha", cx);
            plant_plain(app, 2, "/tmp", cx);
            let mut cfg = cx.global::<Config>().clone();
            cfg.sidebar_auto_grouping = false;
            cx.set_global(cfg);
            cx.notify();
            work
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            let keys = app.sidebar_group_keys(cx);
            assert_eq!(keys, vec![Some(GroupKey::Pinned(work)), None, None]);
            let sections = sidebar_sections(&keys, &app.sidebar_groups);
            assert_eq!(
                sections.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
                vec![Some("work".into()), None],
                "the pinned header, then a flat list with no header over it"
            );
        });

        app.update(&mut vcx, |_, cx| {
            let mut cfg = cx.global::<Config>().clone();
            cfg.sidebar_auto_grouping = true;
            cx.set_global(cfg);
            cx.notify();
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            let keys = app.sidebar_group_keys(cx);
            assert_eq!(
                keys,
                vec![Some(GroupKey::Pinned(work)), repo("/w/alpha"), None]
            );
            let sections = sidebar_sections(&keys, &app.sidebar_groups);
            assert_eq!(
                sections.last().and_then(|s| s.name.clone()),
                Some("Ungrouped".into()),
                "beside an auto group, the rest is Ungrouped again"
            );
        });
    }

    /// Rule 2: a tab walking into a pinned folder joins it.
    #[gpui::test]
    fn a_tab_walking_into_a_pinned_folder_joins_it(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        let probed = app.update(&mut vcx, |app, cx| {
            plant_plain(app, 0, "/w/elsewhere", cx);
            plant_plain(app, 1, "/w/elsewhere", cx);
            let probed = folder(app, "/w/probed", cx);
            cx.notify();
            probed
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, cx| {
            plant_repo(app, 0, "/w/probed/sub", "/w/probed", cx);
            cx.notify();
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            assert_eq!(app.tabs[0].group.get(), Some(probed), "walked in: joined");
            assert_eq!(app.tabs[1].group.get(), None, "stayed out: did not");
            assert_eq!(
                app.sidebar_group_keys(cx)[0],
                Some(GroupKey::Pinned(probed)),
                "and the pinned folder beats the repo root it sits in"
            );
        });
    }

    /// Nested folders: the deepest one a tab is inside wins, so pinning a
    /// monorepo and a package in it files the package's tabs under the
    /// package.
    #[gpui::test]
    fn nested_pinned_folders_file_a_tab_under_the_deepest(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        let (mono, pkg) = app.update(&mut vcx, |app, cx| {
            let mono = folder(app, "/w/mono", cx);
            let pkg = folder(app, "/w/mono/pkg", cx);
            plant_repo(app, 0, "/w/mono/pkg/src", "/w/mono", cx);
            plant_repo(app, 1, "/w/mono/docs", "/w/mono", cx);
            cx.notify();
            (mono, pkg)
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            assert_eq!(app.tabs[0].group.get(), Some(pkg));
            assert_eq!(app.tabs[1].group.get(), Some(mono));
        });
    }

    /// A linked worktree lives outside its main checkout, but its repo home
    /// is that checkout — so pinning the repo keeps its worktrees too.
    #[gpui::test]
    fn a_worktree_joins_the_folder_its_repo_home_is_pinned_as(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        let tty7 = app.update(&mut vcx, |app, cx| {
            let tty7 = folder(app, "/w/tty7", cx);
            plant(
                app,
                0,
                "/tmp/wt/feature/src",
                "/tmp/wt/feature",
                "/w/tty7",
                cx,
            );
            cx.notify();
            tty7
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            assert_eq!(app.tabs[0].group.get(), Some(tty7));
        });
    }

    /// The edge the whole rule turns on. A tab dragged out of a folder group
    /// while it is still in the folder has been told where to go; it must not
    /// be pulled straight back, and only walking out and in again rejoins it.
    #[gpui::test]
    fn a_tab_dragged_out_is_not_pulled_back_until_it_re_enters(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        let probed = app.update(&mut vcx, |app, cx| {
            let probed = folder(app, "/w/probed", cx);
            plant_repo(app, 0, "/w/probed/sub", "/w/probed", cx);
            cx.notify();
            probed
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, cx| {
            assert_eq!(
                app.tabs[0].group.get(),
                Some(probed),
                "joined on the way in"
            );
            app.set_tab_group(0, None, cx);
        });
        for _ in 0..3 {
            app.update(&mut vcx, |_, cx| cx.notify());
            vcx.run_until_parked();
        }
        app.update(&mut vcx, |app, cx| {
            assert_eq!(app.tabs[0].group.get(), None, "still inside: stays out");
            plant_plain(app, 0, "/w/elsewhere", cx);
            cx.notify();
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, cx| {
            assert_eq!(app.tabs[0].group.get(), None, "left: nothing to join");
            plant_repo(app, 0, "/w/probed/sub", "/w/probed", cx);
            cx.notify();
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.tabs[0].group.get(), Some(probed), "re-entered: joined");
        });
    }

    /// A tab restored from the machine tree was filed by whoever had it
    /// last. Sitting in a folder at launch is not walking into it.
    #[gpui::test]
    fn a_restored_tab_is_not_pulled_in_by_where_it_already_is(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update(&mut vcx, |app, cx| {
            app.tabs[0]
                .folder_watch
                .set(crate::core::group_key::EntryWatch::baseline());
            folder(app, "/w/probed", cx);
            plant_repo(app, 0, "/w/probed/sub", "/w/probed", cx);
            cx.notify();
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            assert_eq!(app.tabs[0].group.get(), None);
        });
    }

    /// Deleting a group closes nothing: its tabs go back to auto grouping.
    #[gpui::test]
    fn deleting_a_group_returns_its_tabs_to_auto_grouping(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        let work = app.update(&mut vcx, |app, cx| {
            let work = label(app, "work", cx);
            plant_repo(app, 0, "/w/alpha", "/w/alpha", cx);
            app.set_tab_group(0, Some(work), cx);
            app.set_tab_group(1, Some(work), cx);
            work
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| app.delete_group(work, cx));
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            assert_eq!(app.tabs.len(), 2, "no tab was closed");
            assert!(app.sidebar_groups.pinned.is_empty());
            assert!(app.tabs.iter().all(|t| t.group.get().is_none()));
            assert_eq!(app.sidebar_group_keys(cx)[0], repo("/w/alpha"));
        });
    }

    /// Pinning an auto group keeps the tabs in it now, keeps its fold, and —
    /// for a repo — keeps its folder, so tabs walking in later join too.
    #[gpui::test]
    fn pinning_an_auto_group_keeps_its_tabs_and_its_folder(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);

        app.update(&mut vcx, |app, cx| {
            plant_repo(app, 0, "/w/alpha", "/w/alpha", cx);
            plant_repo(app, 1, "/w/alpha/src", "/w/alpha", cx);
            plant_repo(app, 2, "/w/beta", "/w/beta", cx);
            app.toggle_sidebar_group(repo("/w/alpha").as_ref(), cx);
            cx.notify();
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, cx| {
            app.pin_auto_group(AutoKey::Repo(PathBuf::from("/w/alpha")), cx)
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            let group = app.sidebar_groups.pinned.first().expect("pinned");
            assert_eq!(group.folder.as_deref(), Some("/w/alpha"));
            assert!(group.collapsed, "the fold came along");
            assert!(app.sidebar_groups.auto_collapsed.is_empty());
            assert_eq!(app.tabs[0].group.get(), Some(group.id));
            assert_eq!(app.tabs[1].group.get(), Some(group.id));
            assert_eq!(app.tabs[2].group.get(), None, "beta stays auto");
        });
    }

    /// Moving a tab into an auto group pins that group, in one edit: the
    /// group's own tabs and the moved one end up in a single folder group.
    #[gpui::test]
    fn moving_a_tab_into_an_auto_group_pins_it_with_the_tab(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        let r = AutoKey::Repo(PathBuf::from("/w/r"));
        app.update(&mut vcx, |app, cx| {
            for i in 0..2 {
                *app.tabs[i].auto_group.borrow_mut() = Some(r.clone());
            }
            *app.tabs[2].auto_group.borrow_mut() = Some(AutoKey::Repo(PathBuf::from("/w/s")));
            cx.notify();
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            app.move_tab_to(2, GroupKey::Auto(r.clone()), cx)
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            let [group] = app.sidebar_groups.pinned.as_slice() else {
                panic!("exactly one pinned group: {:?}", app.sidebar_groups.pinned);
            };
            assert_eq!(group.folder.as_deref(), Some("/w/r"));
            for i in 0..3 {
                assert_eq!(app.tabs[i].group.get(), Some(group.id), "tab {i}");
            }
            let keys = app.sidebar_group_keys(cx);
            assert!(
                !keys.contains(&Some(GroupKey::Auto(r.clone()))),
                "r is no longer an auto group"
            );
        });
    }

    /// A tab dragged out of a folder group while still in the repo is drawn
    /// under the repo's auto group, beside the folder group keeping the same
    /// directory. Moving a tab into that auto group joins the kept group
    /// rather than pinning the folder a second time.
    #[gpui::test]
    fn moving_into_an_auto_group_whose_folder_is_kept_joins_the_kept_group(
        cx: &mut TestAppContext,
    ) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        let r = AutoKey::Repo(PathBuf::from("/w/r"));
        let kept = PinnedGroup::folder(Path::new("/w/r"));
        let id = kept.id;
        app.update(&mut vcx, |app, cx| {
            app.sidebar_groups.pinned.push(kept);
            app.tabs[0].group.set(Some(id));
            for i in 0..2 {
                *app.tabs[i].auto_group.borrow_mut() = Some(r.clone());
            }
            *app.tabs[2].auto_group.borrow_mut() = Some(AutoKey::Repo(PathBuf::from("/w/s")));
            cx.notify();
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, cx| {
            assert!(
                app.sidebar_group_keys(cx)
                    .contains(&Some(GroupKey::Auto(r.clone()))),
                "tab 1 is drawn under the repo's auto group"
            );
            app.move_tab_to(2, GroupKey::Auto(r.clone()), cx)
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            let [group] = app.sidebar_groups.pinned.as_slice() else {
                panic!("still one pinned group: {:?}", app.sidebar_groups.pinned);
            };
            assert_eq!(group.id, id);
            for i in 0..3 {
                assert_eq!(app.tabs[i].group.get(), Some(id), "tab {i}");
            }
        });
    }

    /// A pinned group with no tabs is still drawn — it is kept until it is
    /// deleted — while an auto group with none simply is not there.
    #[gpui::test]
    fn an_empty_pinned_group_still_has_a_section(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update(&mut vcx, |app, cx| {
            let work = label(app, "work", cx);
            let keys = app.sidebar_group_keys(cx);
            let sections = sidebar_sections(&keys, &app.sidebar_groups);
            assert_eq!(sections[0].key, Some(GroupKey::Pinned(work)));
            assert!(sections[0].tabs.is_empty());
        });
    }

    #[gpui::test]
    fn folding_a_group_takes_its_rows_off_the_sidebar(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        let alpha = AutoKey::Repo(PathBuf::from("/w/alpha"));
        let beta = AutoKey::Repo(PathBuf::from("/w/beta"));

        app.update(&mut vcx, |app, cx| {
            for (i, root) in [(0, &alpha), (1, &alpha), (2, &beta)] {
                *app.tabs[i].auto_group.borrow_mut() = Some(root.clone());
            }
            app.active = 2;
            cx.notify();
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            assert!(
                (0..3).all(|i| drawn(app, i)),
                "every row is on screen before anything is folded"
            );
        });

        let alpha_key = GroupKey::Auto(alpha.clone());
        app.update(&mut vcx, |app, cx| {
            app.toggle_sidebar_group(Some(&alpha_key), cx)
        });
        settle_fold(&mut vcx);

        app.update(&mut vcx, |app, _| {
            assert!(
                !drawn(app, 0) && !drawn(app, 1),
                "the folded group's rows left no rectangle behind"
            );
            assert!(drawn(app, 2), "the group next to it is untouched");
            assert_eq!(
                app.sidebar_groups.auto_collapsed,
                vec![alpha.clone()],
                "the fold is kept with the workspace, where the next launch reads it"
            );
        });

        app.update(&mut vcx, |app, cx| {
            app.toggle_sidebar_group(Some(&alpha_key), cx)
        });
        settle_fold(&mut vcx);

        app.update(&mut vcx, |app, _| {
            assert!((0..3).all(|i| drawn(app, i)), "unfolding brings them back");
            assert!(
                app.sidebar_groups.auto_collapsed.is_empty(),
                "and takes the entry back out rather than piling up"
            );
        });
    }

    #[gpui::test]
    fn a_search_outranks_a_fold(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let alpha = AutoKey::Repo(PathBuf::from("/w/alpha"));

        app.update(&mut vcx, |app, cx| {
            for i in 0..2 {
                *app.tabs[i].auto_group.borrow_mut() = Some(alpha.clone());
            }
            app.toggle_sidebar_group(Some(&GroupKey::Auto(alpha.clone())), cx);
        });
        settle_fold(&mut vcx);
        app.update(&mut vcx, |app, _| {
            assert!(!drawn(app, 1), "folded, so the row is not drawn");
        });

        // Whatever the row is actually showing — the label is derived from the
        // test process's cwd, and this has to be a query that matches it.
        app.update_in(&mut vcx, |app, window, cx| {
            let label = app.tab_label(&app.tabs[1], 1, Some(window), cx).to_string();
            app.sidebar_search.update(cx, |state, cx| {
                state.set_value(&label, window, cx);
            });
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            assert!(
                drawn(app, 1),
                "a row a query matches has to show, fold or no fold"
            );
        });
    }

    /// A row named by something else still answers to the directory it shows
    /// underneath: the second line is the only place on the rail that says
    /// where the session runs, so a query naming it has to find the row.
    #[gpui::test]
    fn a_search_finds_a_row_by_the_directory_it_shows(cx: &mut TestAppContext) {
        use crate::daemon::protocol::DaemonMsg;
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        for (stream, path) in streams.iter_mut().zip(["d:/ddd/xxx", "d:/eee/yyy"]) {
            DaemonMsg::Cwd(PathBuf::from(path)).encode(stream).unwrap();
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if app.update_in(&mut vcx, |app, window, cx| {
                let titles = app.sidebar_titles(window, cx);
                titles[0].0 == "xxx" && titles[1].0 == "yyy"
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "cwd did not reach the sidebar"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // The first row's title is its own name, so its title matches nothing
        // in the query — only the directory under it does.
        app.update(&mut vcx, |app, cx| {
            app.tabs[0].name = Some("api".into());
            cx.notify();
        });
        vcx.run_until_parked();

        app.update_in(&mut vcx, |app, window, cx| {
            app.sidebar_search.update(cx, |state, cx| {
                state.set_value("xxx", window, cx);
            });
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert!(drawn(app, 0), "the directory under the name finds its row");
            assert!(!drawn(app, 1), "and the other directory's row stays out");
        });
    }

    /// A fold hides every row the group has, the active one included. The
    /// alternative — leaving the active row on screen under a shut chevron,
    /// with the header counting rows that are not drawn — looks like a list
    /// that failed to load, which is what folding a group you are working in
    /// used to produce.
    #[gpui::test]
    fn a_fold_hides_the_active_row_too(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let alpha = GroupKey::Auto(AutoKey::Repo(PathBuf::from("/w/alpha")));

        app.update(&mut vcx, |app, cx| {
            for i in 0..2 {
                *app.tabs[i].auto_group.borrow_mut() = alpha.auto().cloned();
            }
            app.active = 0;
            app.toggle_sidebar_group(Some(&alpha), cx);
        });
        settle_fold(&mut vcx);

        app.update(&mut vcx, |app, _| {
            assert!(!drawn(app, 0), "the active row folds away with the rest");
            assert!(!drawn(app, 1), "and so does everything else in the group");
        });

        app.update(&mut vcx, |app, cx| {
            app.toggle_sidebar_group(Some(&alpha), cx)
        });
        settle_fold(&mut vcx);

        app.update(&mut vcx, |app, _| {
            assert!((0..2).all(|i| drawn(app, i)), "unfolding brings both back");
        });
    }
    /// The divider stands between kept and derived groups, so it is there
    /// exactly when something is kept — and it is recorded, because a tab
    /// dropped below it leaves its pinned group.
    #[gpui::test]
    fn the_divider_is_drawn_once_something_is_pinned(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update(&mut vcx, |_, cx| cx.notify());
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert!(app.sidebar_divider.get().is_none(), "nothing kept, no line");
        });

        app.update(&mut vcx, |app, cx| {
            label(app, "work", cx);
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, _| {
            assert!(app.sidebar_divider.get().is_some(), "kept, so a line");
        });
    }

    /// An empty pinned group stays on screen, and takes drops like any other:
    /// its block is recorded where a dragged tab looks for somewhere to land.
    #[gpui::test]
    fn an_empty_pinned_group_is_drawn_and_takes_drops(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        let work = app.update(&mut vcx, |app, cx| label(app, "work", cx));
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            let landing = app.sidebar_group_slots.borrow();
            let block = landing
                .iter()
                .find(|(id, _)| *id == work)
                .expect("the empty group was drawn");
            assert!(block.1.size.height > px(0.));
        });
    }

    /// Pinned headers are ordered by hand; a drag lands as a new order for
    /// the list, not for the tabs.
    #[gpui::test]
    fn a_pinned_drag_reorders_the_groups_not_the_tabs(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        app.update(&mut vcx, |app, cx| {
            let (a, b, c) = (
                label(app, "a", cx),
                label(app, "b", cx),
                label(app, "c", cx),
            );
            app.set_tab_group(0, Some(a), cx);
            app.set_tab_group(1, Some(c), cx);
            let tabs: Vec<_> = app.tabs.iter().map(|t| t.tree_id.get()).collect();
            app.apply_pinned_order(&[2, 0, 1], cx);
            assert_eq!(
                app.pinned_group_names()
                    .into_iter()
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>(),
                vec![c, a, b]
            );
            assert_eq!(
                app.tabs.iter().map(|t| t.tree_id.get()).collect::<Vec<_>>(),
                tabs,
                "the tabs stayed where they were"
            );
            // An order that is not a permutation of the list changes nothing.
            app.apply_pinned_order(&[0, 1], cx);
            assert_eq!(app.sidebar_groups.pinned.len(), 3);
        });
    }

    /// "New Tab" on a pinned group opens a tab in it — joining outright,
    /// without waiting for a cwd to walk in, since a label group has nothing
    /// to walk into.
    #[gpui::test]
    fn a_label_group_can_be_filled_from_its_header(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        let before = app.update(&mut vcx, |app, _| app.tabs.len());
        let work = app.update_in(&mut vcx, |app, window, cx| {
            let work = label(app, "work", cx);
            app.new_tab_in_group(GroupKey::Pinned(work), window, cx);
            work
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            // A harness without a daemon may refuse to spawn; when it does
            // open one, it has to be in the group.
            if app.tabs.len() > before {
                assert_eq!(app.tabs[app.active].group.get(), Some(work));
            }
        });
    }

    /// Clearing a folder keeps the name the header was showing: a folder
    /// group nobody renamed reads its folder's name, and would read nothing
    /// once the folder is gone.
    #[gpui::test]
    fn clearing_a_folder_keeps_the_name_it_was_showing(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update(&mut vcx, |app, cx| {
            let tty7 = folder(app, "/w/tty7", cx);
            app.set_group_folder(tty7, None, cx);
            let group = app.sidebar_groups.get(tty7).expect("still pinned");
            assert_eq!(group.folder, None);
            assert_eq!(group.given_name(), Some("tty7"));
            app.set_group_folder(tty7, Some(PathBuf::from("/w/else")), cx);
            let group = app.sidebar_groups.get(tty7).expect("still pinned");
            assert_eq!(group.folder.as_deref(), Some("/w/else"));
            assert_eq!(group.given_name(), Some("tty7"), "a set name stays");
        });
    }
    /// A folder dropped from Finder is pinned; a file is let fall, and a
    /// folder already pinned is not pinned twice.
    #[gpui::test]
    fn a_dropped_folder_is_pinned_and_a_dropped_file_is_not(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("notes.txt");
        std::fs::write(&file, "x").expect("write");

        app.update(&mut vcx, |app, cx| {
            let paths = [dir.path().to_path_buf(), file.clone()];
            app.pin_dropped_folders(&paths, cx);
            app.pin_dropped_folders(&paths, cx);
            let folders: Vec<_> = app
                .sidebar_groups
                .pinned
                .iter()
                .map(|g| g.folder.clone())
                .collect();
            assert_eq!(
                folders,
                vec![Some(dir.path().to_string_lossy().into_owned())]
            );
        });
    }

    /// Groups that arrive from another window, or from the machine at launch,
    /// are not folders this window's tabs walked into. A tab sitting in one —
    /// here, one that was dragged out of it — stays where it is.
    #[gpui::test]
    fn groups_arriving_from_elsewhere_pull_no_tab_in(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);

        app.update(&mut vcx, |app, cx| {
            plant_repo(app, 0, "/w/probed/sub", "/w/probed", cx);
            cx.notify();
        });
        vcx.run_until_parked();
        app.update(&mut vcx, |app, cx| {
            let mut groups = WorkspaceGroups::default();
            groups
                .pinned
                .push(PinnedGroup::folder(Path::new("/w/probed")));
            app.adopt_sidebar_groups(groups, cx);
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            assert_eq!(app.tabs[0].group.get(), None);
        });
    }

    /// A tab restored from the tree is drawn in the auto group it last had
    /// before any probe has answered — the launch no longer parks every tab
    /// in Ungrouped — and the live answer, once it lands, wins and becomes
    /// the new hint. A hint never outranks a pinned group.
    #[gpui::test]
    fn a_restored_tab_is_drawn_from_its_hint_until_a_probe_answers(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);

        app.update(&mut vcx, |app, cx| {
            for i in 0..2 {
                let pane = std::mem::replace(&mut app.tabs[i].pane, crate::ui::pane::Pane::Empty);
                let tree = tty7_core::core::machine::Tab {
                    hibernated: false,
                    id: app.tabs[i].tree_id.get(),
                    name: None,
                    group: None,
                    last_auto: Some(AutoKey::Repo(PathBuf::from("/w/alpha"))),
                    root: tty7_core::core::machine::PaneNode::Leaf { pane: 1 },
                };
                app.tabs[i] = crate::ui::app::Tab::from_tree(&tree, pane);
            }
            let work = label(app, "work", cx);
            app.tabs[1].group.set(Some(work));
            let keys = app.sidebar_group_keys(cx);
            assert_eq!(
                keys[0],
                repo("/w/alpha"),
                "drawn from the hint, no probe yet"
            );
            assert_eq!(
                keys[1],
                Some(GroupKey::Pinned(work)),
                "a pinned group outranks any hint"
            );
            plant_repo(app, 0, "/w/beta/src", "/w/beta", cx);
            cx.notify();
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, cx| {
            assert_eq!(
                app.sidebar_group_keys(cx)[0],
                repo("/w/beta"),
                "the probe wins"
            );
            let (desired, _, _) = crate::ui::tree_sync::desired_tabs(app, cx);
            assert_eq!(
                desired[0].last_auto,
                Some(AutoKey::Repo(PathBuf::from("/w/beta"))),
                "and is what goes up as the next launch's hint"
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::test_window::harness_with_tabs;
    use gpui::{Modifiers, MouseButton, TestAppContext, point};

    /// A drag that starts the instant the button goes down must pick the row
    /// up. The old hold gate installed `on_drag` only after 300ms, so a quick
    /// press-and-move happened before any drag listener existed and the row
    /// stayed put for the whole gesture.
    #[gpui::test]
    fn a_quick_press_and_move_lifts_the_row(cx: &mut TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};

        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
        });
        vcx.run_until_parked();

        let from = vcx
            .debug_bounds("sidebar-row-0")
            .expect("row 0 is drawn")
            .center();
        vcx.simulate_mouse_move(from, None, Modifiers::none());
        vcx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        // No hold, no timer advance: one move past gpui's 2px drag slop.
        vcx.simulate_mouse_move(
            point(from.x, from.y + px(10.)),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        vcx.run_until_parked();

        let lifted = app.update_in(&mut vcx, |app, _, _| {
            reorder::dragged_sidebar_tab(&app.reorder)
        });
        assert!(
            lifted.is_some(),
            "a quick press-and-move must start the sidebar drag"
        );
    }

    /// A terminal states where it is (`user@host:~/dir`) far more often than it
    /// names itself, so only a title that is not a path earns the first line.
    #[test]
    fn a_stated_title_rides_above_the_directory_unless_it_is_only_a_path() {
        let view = |osc: &str| tty7_core::core::tab_view::TabView {
            id: tty7_core::core::machine::TabId::new(),
            name: None,
            title: String::new(),
            osc_title: Some(osc.to_string()),
            task_title: None,
            cwd: None,
            agent: None,
            status: None,
            live: true,
            panes: 1,
        };
        // What the program calls itself.
        assert_eq!(stated_title(&view("vim"), false).as_deref(), Some("vim"));
        assert_eq!(
            stated_title(&view("npm run dev"), false).as_deref(),
            Some("npm run dev")
        );
        // Where the shell is: the directory line's job, not the first line's.
        assert_eq!(stated_title(&view("user@host:~/essrj"), false), None);
        assert_eq!(stated_title(&view("C:/Users/dev/app"), true), None);
        // A remote title names the machine, and only a remote pane has one.
        assert_eq!(
            stated_title(&view("deploy@prod-01:/srv/app"), true).as_deref(),
            Some("deploy@prod-01")
        );
        assert_eq!(stated_title(&view("deploy@prod-01:/srv/app"), false), None);
    }

    #[test]
    fn reveal_shift_moves_only_rows_out_of_view() {
        let view = (px(100.), px(400.));
        // On screen, or cut by an edge: a click there scrolls nothing.
        assert_eq!(reveal_shift((px(200.), px(230.)), px(0.), view), px(0.));
        assert_eq!(reveal_shift((px(90.), px(120.)), px(0.), view), px(0.));
        assert_eq!(reveal_shift((px(390.), px(420.)), px(0.), view), px(0.));
        // Above: its top lands on the top edge.
        assert_eq!(reveal_shift((px(10.), px(40.)), px(0.), view), px(90.));
        // Below: its bottom lands on the bottom edge.
        assert_eq!(reveal_shift((px(500.), px(530.)), px(0.), view), px(-130.));
    }

    #[test]
    fn a_first_row_revealed_from_above_brings_its_header() {
        let view = (px(100.), px(400.));
        // The header's top, not the row's, lands on the top edge.
        assert_eq!(reveal_shift((px(10.), px(40.)), px(23.), view), px(113.));
        // A header half under the top edge, row on screen: still nothing.
        assert_eq!(reveal_shift((px(110.), px(140.)), px(23.), view), px(0.));
        // Below: the header is already above the row, only the bottom counts.
        assert_eq!(reveal_shift((px(500.), px(530.)), px(23.), view), px(-130.));
    }

    /// Switching tabs leaves a row that is already on screen where it is. The
    /// list's direct children are group blocks, not rows, so asking the scroll
    /// container for child `tab index` names the wrong block — and a block
    /// below the fold drags the whole list up to it, which is the jump a click
    /// on a visible row used to make.
    #[gpui::test]
    fn activating_a_visible_row_does_not_move_the_list(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 8);
        let (a, b) = (
            AutoKey::Repo(PathBuf::from("/w/a")),
            AutoKey::Repo(PathBuf::from("/w/b")),
        );
        app.update(&mut vcx, |app, cx| {
            for i in 0..4 {
                *app.tabs[i].auto_group.borrow_mut() = Some(a.clone());
            }
            for i in 4..8 {
                *app.tabs[i].auto_group.borrow_mut() = Some(b.clone());
            }
            app.active = 0;
            cx.notify();
        });
        vcx.simulate_resize(gpui::size(px(360.), px(900.)));
        vcx.run_until_parked();

        let (view, row) = app.update(&mut vcx, |app, _| {
            (app.sidebar_scroll.bounds(), app.sidebar_slots.borrow()[3])
        });
        assert!(
            row.top() >= view.top() && row.bottom() <= view.bottom(),
            "the row this clicks is on screen: {row:?} in {view:?}"
        );
        let before = app.update(&mut vcx, |app, _| app.sidebar_scroll.offset().y);

        app.update_in(&mut vcx, |app, window, cx| app.activate(3, window, cx));
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            assert_eq!(
                app.sidebar_scroll.offset().y,
                before,
                "a click on a row already in view scrolls nothing"
            );
            assert_eq!(
                app.sidebar_slots.borrow()[3].top(),
                row.top(),
                "and the row the click landed on stays under the pointer"
            );
        });
    }

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    /// The auto group keyed on repo root `s`.
    fn g(s: &str) -> GroupKey {
        GroupKey::Auto(AutoKey::Repo(p(s)))
    }

    fn host(s: &str) -> GroupKey {
        GroupKey::Auto(AutoKey::SshHost(s.into()))
    }

    fn none() -> WorkspaceGroups {
        WorkspaceGroups::default()
    }

    /// Two machines' `/home/ubuntu` are two directories: each host gets a
    /// group of its own, named for the host.
    #[test]
    fn ssh_tabs_on_two_hosts_land_in_two_groups() {
        let keys = [
            Some(host("ubuntu@alpha")),
            Some(host("ubuntu@beta")),
            Some(host("ubuntu@alpha")),
        ];
        let sections = sidebar_sections(&keys, &none());
        let shape: Vec<(Option<String>, Vec<usize>)> =
            sections.into_iter().map(|s| (s.name, s.tabs)).collect();
        assert_eq!(
            shape,
            vec![
                (Some("ubuntu@alpha".into()), vec![0, 2]),
                (Some("ubuntu@beta".into()), vec![1]),
            ]
        );
    }

    #[test]
    fn a_shell_that_sshd_onward_groups_by_host_and_wsl_does_not() {
        use crate::daemon::protocol::{RemoteContext, RemoteKind};
        let ctx = |kind| RemoteContext {
            kind,
            argv: vec![],
            target: "u@h".into(),
        };
        assert_eq!(
            ssh_host(Some(&ctx(RemoteKind::Ssh))).as_deref(),
            Some("u@h")
        );
        assert_eq!(
            ssh_host(Some(&ctx(RemoteKind::NativeSsh))).as_deref(),
            Some("u@h")
        );
        assert_eq!(ssh_host(Some(&ctx(RemoteKind::Wsl))), None);
        assert_eq!(ssh_host(None), None);
    }

    #[test]
    fn sections_order_groups_by_first_appearance_ungrouped_last() {
        let keys = vec![
            Some(g("/w/beta")),
            None,
            Some(g("/w/alpha")),
            Some(g("/w/beta")),
        ];
        let sections = sidebar_sections(&keys, &none());
        let shape: Vec<(Option<GroupKey>, Option<String>, Vec<usize>)> = sections
            .into_iter()
            .map(|s| (s.key, s.name, s.tabs))
            .collect();
        assert_eq!(
            shape,
            vec![
                (Some(g("/w/beta")), Some("beta".into()), vec![0, 3]),
                (Some(g("/w/alpha")), Some("alpha".into()), vec![2]),
                (None, Some("Ungrouped".into()), vec![1]),
            ]
        );

        let flat = sidebar_sections(&[None, None], &none());
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].name, None);
        assert_eq!(flat[0].tabs, vec![0, 1]);
    }

    /// Pinned groups come first, in the order the user gave them, whatever
    /// order their tabs are in — and an empty one keeps its place.
    #[test]
    fn pinned_groups_lead_in_their_own_order_empty_or_not() {
        let mut groups = none();
        let (a, b, c) = (
            PinnedGroup::label("a"),
            PinnedGroup::folder(Path::new("/w/b")),
            PinnedGroup::label("c"),
        );
        groups.pinned = vec![a.clone(), b.clone(), c.clone()];
        let keys = vec![
            Some(g("/w/r")),
            Some(GroupKey::Pinned(c.id)),
            Some(GroupKey::Pinned(a.id)),
            None,
        ];
        let sections = sidebar_sections(&keys, &groups);
        let shape: Vec<(Option<String>, Vec<usize>)> =
            sections.into_iter().map(|s| (s.name, s.tabs)).collect();
        assert_eq!(
            shape,
            vec![
                (Some("a".into()), vec![2]),
                (Some("b".into()), vec![]),
                (Some("c".into()), vec![1]),
                (Some("r".into()), vec![0]),
                (Some("Ungrouped".into()), vec![3]),
            ]
        );
    }

    /// "Move to Group" offers every group the sidebar draws — auto groups
    /// too, not just the pinned ones — in sidebar order.
    #[test]
    fn move_targets_list_every_sidebar_group_in_order() {
        let mut groups = none();
        let work = PinnedGroup::label("work");
        groups.pinned = vec![work.clone()];
        let keys = vec![
            Some(g("/w/r")),
            Some(GroupKey::Pinned(work.id)),
            Some(host("u@h")),
            None,
        ];
        let shape = |index| -> Vec<(GroupKey, String, bool)> {
            move_targets(&keys, &groups, index)
                .into_iter()
                .map(|m| (m.key, m.name, m.checked))
                .collect()
        };
        assert_eq!(
            shape(0),
            vec![
                (GroupKey::Pinned(work.id), "work".into(), false),
                (g("/w/r"), "r".into(), true),
                (host("u@h"), "u@h".into(), false),
            ]
        );
        let checked = |index| -> Vec<bool> { shape(index).into_iter().map(|m| m.2).collect() };
        assert_eq!(checked(1), vec![true, false, false]);
        assert_eq!(
            checked(3),
            vec![false, false, false],
            "an ungrouped tab is in none"
        );
        assert!(move_targets(&[None], &none(), 0).is_empty());
    }

    /// With pinned groups and nothing auto-grouped below them, the rest is
    /// just the list — a header reading "Ungrouped" over all of it would be a
    /// label on nothing.
    #[test]
    fn below_pinned_groups_the_rest_needs_no_header_on_its_own() {
        let mut groups = none();
        let work = PinnedGroup::label("work");
        groups.pinned = vec![work.clone()];
        let keys = vec![Some(GroupKey::Pinned(work.id)), None];
        let sections = sidebar_sections(&keys, &groups);
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[1].name, None);
        assert_eq!(sections[1].tabs, vec![1]);
    }

    /// The badge on a row and the tab ⌘N opens are two readings of one order,
    /// taken in two places. Grouping makes them diverge from `self.tabs`
    /// order — tab 3 sits in the second row here — so if they are ever read
    /// off different things, the badge names a chord that opens another tab.
    #[test]
    fn a_row_badge_names_the_chord_that_opens_that_row() {
        let keys = vec![
            Some(g("/w/beta")),
            None,
            Some(g("/w/alpha")),
            Some(g("/w/beta")),
        ];
        // What `visual_tab_order` returns for a left tab bar.
        let order: Vec<usize> = sidebar_sections(&keys, &none())
            .into_iter()
            .flat_map(|s| s.tabs)
            .collect();
        assert_eq!(order, vec![0, 3, 2, 1]);

        let mut badge_pos = vec![0usize; keys.len()];
        for (n, i) in order.iter().copied().enumerate() {
            badge_pos[i] = n;
        }
        for (row, tab) in order.iter().copied().enumerate() {
            // ActivateTabN → activate_visual(N - 1) → order[N - 1].
            let chord = tab_badge_label(badge_pos[tab]);
            let opens = order[badge_pos[tab]];
            assert_eq!(
                opens, tab,
                "row {row} badges ⌘{chord}, which opens tab {opens}"
            );
        }
    }

    #[test]
    fn reordered_rows_moves_within_the_group_only() {
        let keys = vec![
            Some(g("/w/alpha")),
            Some(g("/w/beta")),
            Some(g("/w/alpha")),
            None,
        ];
        let alpha = Some(g("/w/alpha"));
        assert_eq!(
            reordered_rows(&keys, &none(), &alpha, &[0, 2], 0, 1),
            Some(vec![2, 0, 1, 3])
        );
        assert_eq!(
            reordered_rows(&keys, &none(), &alpha, &[0, 2], 1, 0),
            Some(vec![2, 0, 1, 3])
        );
        assert_eq!(reordered_rows(&keys, &none(), &alpha, &[0, 2], 1, 1), None);
    }

    #[test]
    fn reordered_rows_leaves_filtered_out_rows_alone() {
        let keys = vec![Some(g("/w/a")), Some(g("/w/a")), Some(g("/w/a"))];
        let a = Some(g("/w/a"));
        assert_eq!(
            reordered_rows(&keys, &none(), &a, &[0, 2], 0, 1),
            Some(vec![1, 2, 0])
        );
    }

    /// A pinned group is where a tab was put, and rows move within it the
    /// same way they move within a repo group.
    #[test]
    fn rows_reorder_inside_a_pinned_group_too() {
        let mut groups = none();
        let work = PinnedGroup::label("work");
        groups.pinned = vec![work.clone()];
        let w = Some(GroupKey::Pinned(work.id));
        let keys = vec![w.clone(), Some(g("/w/beta")), w.clone()];
        assert_eq!(
            reordered_rows(&keys, &groups, &w, &[0, 2], 0, 1),
            Some(vec![2, 0, 1])
        );
    }

    #[test]
    fn regrouped_order_moves_the_group_into_the_target_slot() {
        let keys = vec![
            Some(g("/w/alpha")),
            None,
            Some(g("/w/beta")),
            Some(g("/w/alpha")),
            Some(g("/w/gamma")),
        ];
        let r = |s: &str| AutoKey::Repo(p(s));
        assert_eq!(
            regrouped_order(&keys, &r("/w/gamma"), &r("/w/alpha")),
            Some(vec![4, 0, 3, 2, 1])
        );
        assert_eq!(
            regrouped_order(&keys, &r("/w/alpha"), &r("/w/gamma")),
            Some(vec![2, 4, 0, 3, 1])
        );
    }

    #[test]
    fn regrouped_order_ignores_self_and_unknown_roots() {
        let keys = vec![Some(g("/w/alpha")), Some(g("/w/beta"))];
        let r = |s: &str| AutoKey::Repo(p(s));
        assert_eq!(regrouped_order(&keys, &r("/w/alpha"), &r("/w/alpha")), None);
        assert_eq!(regrouped_order(&keys, &r("/w/gone"), &r("/w/beta")), None);
        assert_eq!(regrouped_order(&keys, &r("/w/alpha"), &r("/w/gone")), None);
    }

    #[test]
    fn reordered_pinned_moves_a_header_among_the_ones_shown() {
        let ids: Vec<GroupId> = (0..4).map(|_| GroupId::new()).collect();
        // All four shown: dragging the first onto the third.
        assert_eq!(reordered_pinned(&ids, &ids, 0, 2), Some(vec![1, 2, 0, 3]));
        assert_eq!(reordered_pinned(&ids, &ids, 3, 0), Some(vec![3, 0, 1, 2]));
        assert_eq!(reordered_pinned(&ids, &ids, 1, 1), None);
        // A search hides the second; it keeps its place.
        let shown = [ids[0], ids[2], ids[3]];
        assert_eq!(reordered_pinned(&ids, &shown, 2, 0), Some(vec![3, 0, 1, 2]));
    }
}

// ---- Shared with the rest of the app -------------------------------------
//
// The rail is not the only thing that draws a session row: the Agents and
// Recent sections below it, the tab strip above it and the pane header all
// read the same clock and the same inline-input chrome. Those live here
// because this module owns the rail's pacing.

pub(crate) const BREATH_MS: u64 = 2000;
pub(crate) const BADGE_BREATH_MS: u64 = 1000;
pub(crate) const RUNNING_SPIN_MS: u64 = 1000;

impl Tty7App {
    /// The two-button replacement for a row's ✕, drawn in the row it belongs
    /// to. `mr(-ROW_PAD)` rides the cancel mark's hit target out over the row's
    /// right padding, so the ✗ lands exactly where the 8px ✕ sat and the red ✓
    /// extends left.
    fn sidebar_row_confirm(
        &self,
        index: usize,
        confirm: &crate::ui::app::SidebarCloseConfirm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab_id = confirm.tab;
        h_flex()
            .flex_shrink_0()
            .items_center()
            .mr(px(-row_metrics::ROW_PAD))
            .gap(px(2.))
            .child(self.sidebar_confirm_close_button(index, tab_id, confirm.hint.clone(), cx))
            .child(self.sidebar_cancel_close_button(index, tab_id, cx))
            .into_any_element()
    }

    fn sidebar_confirm_close_button(
        &self,
        index: usize,
        tab_id: tty7_core::core::machine::TabId,
        hint: String,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let danger = cx.theme().danger;
        let variant = ButtonCustomVariant::new(cx)
            .color(cx.theme().transparent)
            .foreground(danger)
            .hover(danger.opacity(0.14))
            .active(danger.opacity(0.2));
        crate::ui::tab_strip::hit_target(
            Button::new(("sidebar-close-confirm", index))
                .icon(Icon::new(IconName::Check).size(px(12.)))
                .custom(variant)
                .xsmall()
                .when(cfg!(test), |button| {
                    button.debug_selector(move || format!("sidebar-close-confirm-{index}").into())
                }),
        )
        .tooltip(hint)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.sidebar_row_motion.set_pressed(tab_id, false);
            window.refresh();
            cx.stop_propagation();
            this.confirm_sidebar_tab_close(tab_id, window, cx);
        }))
        .into_any_element()
    }

    fn sidebar_cancel_close_button(
        &self,
        index: usize,
        tab_id: tty7_core::core::machine::TabId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        crate::ui::tab_strip::hit_target(
            Button::new(("sidebar-close-cancel", index))
                .icon(Icon::new(IconName::Close).size(px(12.)))
                .ghost()
                .xsmall(),
        )
        .tooltip(t(L10nKey::Keep))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.sidebar_row_motion.set_pressed(tab_id, false);
            window.refresh();
            cx.stop_propagation();
            this.cancel_sidebar_tab_close(tab_id, cx);
        }))
        .into_any_element()
    }
}

#[cfg(test)]
mod nav_alignment_tests {
    use super::*;
    use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
    use crate::daemon::protocol::DaemonMsg;
    use crate::ui::app::test_window::harness_with_tabs;
    use gpui::TestAppContext;

    /// Inbox and Recent sit outside the scrolling list, but their glyphs start
    /// where a session's front card starts. Match that inset rather than the
    /// slot alone: the card sits inside the slot, and centring a bare glyph
    /// left it ~6px too far right of the cards below.
    #[gpui::test]
    fn inbox_and_recent_icons_line_up_with_the_session_front_card(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        let (tab, leaf) = app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            (
                app.tabs[0].tree_id.get(),
                app.tab_pane_faces(0, window, cx)
                    .first()
                    .map(|face| face.leaf.as_u64()),
            )
        });
        vcx.run_until_parked();
        let front = vcx
            .debug_bounds(format!("stack-card-{tab}-{}", leaf.unwrap()).leak())
            .expect("the session front card is drawn");
        for (nav, icon) in [
            ("sidebar-todo", "sidebar-todo-icon"),
            ("sidebar-recent", "sidebar-recent-icon"),
        ] {
            let row = vcx
                .debug_bounds(nav)
                .unwrap_or_else(|| panic!("{nav} is drawn"));
            let icon = vcx
                .debug_bounds(icon)
                .unwrap_or_else(|| panic!("{icon} is drawn"));
            assert_eq!(
                icon.left(),
                front.left(),
                "{nav}'s leading icon starts at the session card's left edge; row={row:?}, icon={icon:?}, front={front:?}"
            );
        }
    }

    /// A group mark is a glyph from the same set as Inbox / Recent, so it
    /// matches their box and their vertical axis. The old 14px mark sat in a
    /// centred 28px slot: visibly smaller, and off the axis.
    #[gpui::test]
    fn group_icon_matches_nav_icons_in_size_and_center(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            let group = PinnedGroup::label("work");
            let group_id = group.id;
            app.edit_groups(cx, |groups| groups.pinned.push(group));
            app.set_tab_group(0, Some(group_id), cx);
        });
        vcx.run_until_parked();

        let group_icon = vcx
            .debug_bounds("sidebar-group-icon")
            .expect("the group mark is drawn");
        let group_box = vcx
            .debug_bounds("sidebar-group-icon-box")
            .expect("the group glyph box is drawn");
        let nav_icon = vcx
            .debug_bounds("sidebar-todo-icon")
            .expect("the Inbox icon is drawn");

        assert_eq!(
            group_box.size,
            gpui::size(px(17.), px(17.)),
            "the group glyph box is 17px at the default sidebar scale: {group_box:?}"
        );
        assert_eq!(
            group_icon.left(),
            group_box.left(),
            "the group mark starts at the box's left edge: icon={group_icon:?}, box={group_box:?}"
        );
        assert_eq!(
            group_icon.center().y,
            group_box.center().y,
            "the group mark is centered in its box: icon={group_icon:?}, box={group_box:?}"
        );
        assert_eq!(
            group_box.center().x,
            nav_icon.left() + px(17. / 2.),
            "their centers share one vertical axis: group={group_box:?}, nav={nav_icon:?}"
        );
    }

    /// The brand card starts 12px in from the rail's inner edge; the small
    /// state mark gets three pixels more air and ends at 15px. The dot used
    /// to be centred in its 20px column, which left it 18.5px in.
    #[gpui::test]
    fn the_small_status_mark_gets_more_air_than_the_brand_card(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        let (tab, leaf) = app.update_in(&mut vcx, |app, window, cx| {
            (
                app.tabs[0].tree_id.get(),
                app.tab_pane_faces(0, window, cx)
                    .first()
                    .map(|face| face.leaf.as_u64()),
            )
        });
        vcx.run_until_parked();
        let surface = vcx
            .debug_bounds("tab-sidebar-surface")
            .expect("the rail is drawn");
        // The card's own box carries one pixel of ring around its plate.
        let card = vcx
            .debug_bounds(format!("stack-card-{tab}-{}", leaf.unwrap()).leak())
            .expect("the session's front card is drawn");
        let mark = vcx
            .debug_bounds("sidebar-status-dot-0")
            .expect("the row's shell ring is drawn");
        let leading = card.left() + px(1.) - surface.left();
        let trailing = surface.right() - mark.right();
        let expected_leading = px(row_metrics::LIST_PAD + row_metrics::ROW_PAD);
        assert_eq!(
            leading, expected_leading,
            "the card starts at LIST_PAD + ROW_PAD: {card:?}"
        );
        assert_eq!(
            trailing,
            expected_leading + px(3.),
            "the mark ends 3px further in than the card: {mark:?}"
        );
        assert_eq!(
            trailing - leading,
            px(3.),
            "the small dot should keep 3px more air than the card"
        );
    }

    /// A state change must not move the mark sideways. The 7px dot, the
    /// 15px working spinner and the 14px unread pill have different widths;
    /// they share one anchor so the eye follows a fixed axis.
    #[gpui::test]
    fn every_status_state_shares_the_mark_axis(cx: &mut TestAppContext) {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        use crate::daemon::protocol::DaemonMsg;

        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
        let mark = |vcx: &mut gpui::VisualTestContext| {
            vcx.debug_bounds("sidebar-status-mark")
                .expect("the row's state mark is drawn")
        };
        // A shell row draws the hollow ring; it sits on the same anchor.
        let shell = vcx
            .debug_bounds("sidebar-shell-ring")
            .expect("the shell ring is drawn");
        let axis = shell.center().x;

        DaemonMsg::Agent(Some(CLIAgent::Claude))
            .encode(&mut streams[0])
            .unwrap();
        let mut send_status = |vcx: &mut gpui::VisualTestContext, status: AgentStatus| {
            DaemonMsg::AgentStatus(Some(AgentSessionState {
                status,
                session_id: Some("sid-axis".into()),
                launch_argv: Some(vec!["claude".into()]),
                rich: true,
                ..Default::default()
            }))
            .encode(&mut streams[0])
            .unwrap();
            vcx.run_until_parked();
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        for status in [AgentStatus::Working, AgentStatus::Done] {
            send_status(&mut vcx, status);
            while vcx.debug_bounds("sidebar-status-mark").is_none() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the {status:?} status never reached the row"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
                vcx.run_until_parked();
            }
            let got = mark(&mut vcx);
            assert_eq!(
                got.center().x,
                axis,
                "{status:?} moved the mark off its axis: {got:?}"
            );
        }
        // The unread pill is wider still; it grows around the same centre.
        app.update_in(&mut vcx, |app, _, cx| app.mark_tab_unread(0, cx));
        vcx.run_until_parked();
        let pill = mark(&mut vcx);
        assert_eq!(
            pill.center().x,
            axis,
            "the unread pill moved the mark off its axis: {pill:?}"
        );
    }

    /// A subagent row hangs under its session row, and its state dot is the
    /// same 7px mark: both end 15px in from the rail's inner edge and share
    /// one centre line.
    #[gpui::test]
    fn a_subagent_row_dot_shares_the_session_dot_axis(cx: &mut TestAppContext) {
        use crate::core::subagents::{Event, EventKind, Mode, Run, Snapshot, Status};
        use crate::daemon::protocol::DaemonMsg;

        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 1);
        DaemonMsg::Subagents(Some(Snapshot {
            v: 1,
            session_id: "root".into(),
            epoch: "epoch".into(),
            seq: 1,
            runs: vec![Run {
                id: "run-1".into(),
                name: "Explore".into(),
                title: "task".into(),
                status: Status::Running,
                started_at: 1,
                completed_at: None,
                mode: Mode::Live,
                session: None,
                truncated: false,
                events: vec![Event {
                    id: "e1".into(),
                    kind: EventKind::Tool,
                    text: "{}".into(),
                    name: Some("Read".into()),
                    status: Some(Status::Completed),
                }],
            }],
            partial: false,
        }))
        .encode(&mut streams[0])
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
                "the pane never took the subagent snapshot"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let tab = app.read_with(&vcx, |app, _| app.tabs[0].tree_id.get());
        // Double-clicking the row's name opens the subagent rows under it.
        let at = vcx
            .debug_bounds("sidebar-label-0")
            .expect("the session's name is drawn")
            .center();
        vcx.simulate_event(MouseDownEvent {
            position: at,
            modifiers: gpui::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        vcx.simulate_event(MouseUpEvent {
            position: at,
            modifiers: gpui::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        vcx.run_until_parked();
        let sub = vcx
            .debug_bounds(format!("sub-row-dot-{tab}-0").leak())
            .expect("the subagent row is drawn");
        let session = vcx
            .debug_bounds("sidebar-status-dot-0")
            .expect("the session's mark is drawn");
        assert_eq!(
            sub.size,
            gpui::size(px(7.), px(7.)),
            "the subagent dot must be the same 7px mark: {sub:?}"
        );
        assert_eq!(
            sub.right(),
            session.right(),
            "both dots should end at the same 15px inset: {sub:?} vs {session:?}"
        );
        assert_eq!(
            sub.center().x,
            session.center().x,
            "the subagent dot left the session's column: {sub:?} vs {session:?}"
        );
    }

    /// A session's status dot, the Inbox count and EMMA's trailing fold share
    /// one fixed column: same centre, same right inset. The plus is the action
    /// immediately before the fold arrow in that cluster, so it shares the row
    /// rather than the rightmost column.
    ///
    /// The second tab stays ungrouped on purpose: the fold arrow is only drawn
    /// while there are ungrouped rows for it to fold.
    #[gpui::test]
    fn trailing_marks_share_one_axis(cx: &mut TestAppContext) {
        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        DaemonMsg::Agent(Some(CLIAgent::Claude))
            .encode(&mut streams[0])
            .unwrap();
        DaemonMsg::AgentStatus(Some(AgentSessionState {
            status: AgentStatus::Done,
            session_id: Some("sid-axis".into()),
            launch_argv: Some(vec!["claude".into()]),
            rich: true,
            ..Default::default()
        }))
        .encode(&mut streams[0])
        .unwrap();
        app.update_in(&mut vcx, |app, window, cx| {
            app.open_todo(window, cx);
            let group = PinnedGroup::label("work");
            let group_id = group.id;
            app.edit_groups(cx, |groups| groups.pinned.push(group));
            app.set_tab_group(0, Some(group_id), cx);
        });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if vcx.debug_bounds("sidebar-status-0").is_some() {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the agent status never reached the row"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        vcx.run_until_parked();

        let axis = [
            "sidebar-status-0",
            "sidebar-inbox-count",
            "sidebar-section-fold",
        ];
        let boxes: Vec<_> = axis
            .iter()
            .map(|id| {
                vcx.debug_bounds(*id)
                    .unwrap_or_else(|| panic!("{id} is drawn"))
            })
            .collect();
        for (id, bounds) in axis.iter().zip(&boxes) {
            assert_eq!(
                bounds.center().x,
                boxes[0].center().x,
                "{id} shares the trailing column's centre: {boxes:?}"
            );
            assert_eq!(
                bounds.right(),
                boxes[0].right(),
                "{id} shares the trailing column's right inset: {boxes:?}"
            );
        }

        // The close target replaces the state mark. It is wider, so its box
        // must extend further right for the glyph to share the mark's axis.
        let row = vcx
            .debug_bounds("sidebar-row-0")
            .expect("the hovered row is drawn");
        let close_now = vcx
            .debug_bounds("sidebar-close-0")
            .unwrap_or_else(|| panic!("the close button is revealed"));
        // The 7px mark is justified to the end of the 20px slot: 6px row pad
        // plus 3px trailing pad. Its centre is 12.5px in from the row edge.
        let expected_axis =
            row.right() - px(row_metrics::ROW_PAD + 3. + crate::ui::tab_strip::ROW_STATUS_DOT / 2.);
        assert_eq!(
            close_now.center().x,
            expected_axis,
            "the close target's centre must land on the mark's axis"
        );

        let add = vcx
            .debug_bounds("sidebar-section-add")
            .expect("the add action is drawn");
        let fold = boxes[2];
        assert_eq!(add.size, fold.size, "both section actions keep one hit box");
        assert_eq!(
            add.center().y,
            fold.center().y,
            "both section actions sit on one row"
        );
        assert_eq!(
            add.right() + px(4.),
            fold.left(),
            "the add action sits immediately before the fold arrow"
        );
    }
}

#[cfg(test)]
mod subagent_child_tab_tests {
    use super::*;
    use crate::ui::app::test_window::harness_with_tabs;
    use gpui::TestAppContext;

    /// A subagent's child terminal is a real tab in `app.tabs` so its PTY
    /// keeps running, but it has no session row: it is drawn as a sub-row
    /// under its parent. The selection and the ⌘N order follow the rows the
    /// user can actually see.
    #[gpui::test]
    fn a_child_tab_has_no_row_and_keeps_its_parent_selected(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let parent = app.update_in(&mut vcx, |app, _, cx| {
            let leaf = app.tabs[0].pane.leaves()[0].entity_id();
            let owner = crate::ui::app::SubagentParent {
                tab: app.tabs[0].born,
                pane: leaf,
            };
            // Stand in for the auto-opened terminal: a child tab carries the
            // parent's identity and the run id, without a real PTY in the
            // harness.
            app.tabs[1].subagent_of = Some((owner, "run-1".into()));
            app.active = 1;
            cx.notify();
            app.tabs[0].tree_id.get()
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, cx| {
            assert_eq!(
                app.visible_tab_indices(),
                vec![0],
                "only the session gets a row"
            );
            assert_eq!(
                app.visual_tab_order(cx),
                vec![0],
                "the child is not a ⌘N target"
            );
            assert_eq!(
                app.active_session_row(),
                Some((0, parent)),
                "viewing the child keeps the parent row lit"
            );
        });
        vcx.run_until_parked();
        let child = vcx.debug_bounds("sidebar-row-1");
        assert!(child.is_none(), "the child tab drew no sidebar row");
        assert!(
            vcx.debug_bounds("sidebar-row-0").is_some(),
            "the parent row is still drawn"
        );
    }

    /// Closing a session takes its child terminals with it: a `pi --session`
    /// PTY must not outlive the row it hangs under.
    #[gpui::test]
    fn closing_a_session_removes_its_child_tabs(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, _, cx| {
            let owner = crate::ui::app::SubagentParent {
                tab: app.tabs[0].born,
                pane: app.tabs[0].pane.leaves()[0].entity_id(),
            };
            app.tabs[1].subagent_of = Some((owner, "run-1".into()));
            cx.notify();
            assert_eq!(app.tabs.len(), 2);
        });
        app.update_in(&mut vcx, |app, window, cx| {
            app.close_tab(0, window, cx);
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, _| {
            assert!(app.tabs.is_empty(), "the child went with its parent");
        });
    }

    /// Clicking a subagent sub-row with a child terminal goes straight to
    /// that terminal, which is why clicking back to the session row returns
    /// to its own terminal with no feed page covering it.
    #[gpui::test]
    fn a_sub_row_activates_its_child_terminal(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, window, cx| {
            let leaf = app.tabs[0].pane.leaves()[0].entity_id();
            let owner = crate::ui::app::SubagentParent {
                tab: app.tabs[0].born,
                pane: leaf,
            };
            app.tabs[1].subagent_of = Some((owner, "run-1".into()));
            app.activate_subagent_run(0, leaf, "run-1", window, cx);
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, cx| {
            assert_eq!(app.active, 1, "the child terminal came to the front");
            assert!(app.subagent_page.is_none(), "no feed overlay was opened");
            let _ = cx;
        });
    }

    /// A child inserted before the tab on screen must not steal the selection.
    /// Two concurrent delegations are what surfaced this: the app silently
    /// looked at a background terminal and the next `activate` stored the
    /// zoom state against the wrong tab.
    #[gpui::test]
    fn inserting_a_child_before_the_active_tab_keeps_the_selection(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        app.update_in(&mut vcx, |app, _, _| {
            // The user is on tab 2 while tab 0 does the delegating.
            let leaf = app.tabs[0].pane.leaves()[0].entity_id();
            let owner = crate::ui::app::SubagentParent {
                tab: app.tabs[0].born,
                pane: leaf,
            };
            app.active = 2;
            let watched = app.tabs[2].born;
            let mut child = super::Tab::new(crate::ui::pane::Pane::Empty);
            child.subagent_of = Some((owner, "run-1".into()));
            // The same path a real delegation takes.
            app.insert_subagent_child_tab(child, owner.tab);
            assert_eq!(
                app.tabs[app.active].born, watched,
                "the tab on screen changed under the insert"
            );
            assert_eq!(app.tabs[1].subagent_of, Some((owner, "run-1".into())));
        });
    }

    #[gpui::test]
    fn icon_rail_centers_brand_nav_and_session_cards(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let (tab, leaf) = app.update_in(&mut vcx, |app, window, cx| {
            app.sidebar_width.set(icon_rest(row_metrics::AVATAR));
            cx.notify();
            (
                app.tabs[0].tree_id.get(),
                app.tab_pane_faces(0, window, cx)
                    .first()
                    .map(|face| face.leaf.as_u64())
                    .unwrap(),
            )
        });
        vcx.run_until_parked();

        let surface = vcx
            .debug_bounds("tab-sidebar-surface")
            .expect("sidebar rail is drawn");
        let expected_tile = gpui::size(px(ICON_RAIL_TILE_W), px(ICON_RAIL_TILE_H));
        let rail_cx = surface.center().x;

        if !cfg!(target_os = "macos") {
            let brand = vcx
                .debug_bounds("sidebar-icon-brand")
                .expect("tty7 brand tile is drawn in icon rail");
            assert_eq!(brand.size, expected_tile);
            assert!((brand.center().x - rail_cx).abs() <= px(0.5));
        }

        let inbox = vcx
            .debug_bounds("sidebar-icon-inbox")
            .expect("inbox icon tile is drawn");
        let recent = vcx
            .debug_bounds("sidebar-icon-recent")
            .expect("recent icon tile is drawn");
        assert_eq!(inbox.size, expected_tile);
        assert_eq!(recent.size, expected_tile);
        assert!((inbox.center().x - rail_cx).abs() <= px(0.5));
        assert!((recent.center().x - rail_cx).abs() <= px(0.5));
        assert_eq!(recent.top() - inbox.bottom(), px(ICON_RAIL_GAP));

        let row0 = vcx
            .debug_bounds("sidebar-row-0")
            .expect("first session tile is drawn");
        let row1 = vcx
            .debug_bounds("sidebar-row-1")
            .expect("second session tile is drawn");
        let pill = vcx
            .debug_bounds("sidebar-selection-pill")
            .expect("selection pill is drawn");
        let card = vcx
            .debug_bounds(format!("stack-card-{tab}-{leaf}").leak())
            .expect("session front card is drawn");

        assert_eq!(row0.size, expected_tile);
        assert_eq!(pill.size, expected_tile);
        assert_eq!(row1.top() - row0.bottom(), px(ICON_RAIL_GAP));
        assert!((row0.center().x - rail_cx).abs() <= px(0.5));
        assert!((pill.center().x - rail_cx).abs() <= px(0.5));
        assert!((card.center().x - row0.center().x).abs() <= px(0.5));
        assert!((card.center().y - row0.center().y).abs() <= px(0.5));

        let add = vcx
            .debug_bounds("sidebar-icon-add")
            .expect("add tile is drawn");
        let usage = vcx
            .debug_bounds("sidebar-icon-usage")
            .expect("usage tile is drawn");
        let expand = vcx
            .debug_bounds("sidebar-icon-expand")
            .expect("expand tile is drawn");
        for tile in [add, usage, expand] {
            assert_eq!(tile.size, expected_tile);
            assert!((tile.center().x - rail_cx).abs() <= px(0.5));
        }
        assert_eq!(usage.top() - add.bottom(), px(ICON_RAIL_GAP));
        assert_eq!(expand.top() - usage.bottom(), px(ICON_RAIL_GAP));
    }
}

#[cfg(test)]
mod pill_travel_tests {
    use super::*;
    use std::time::Duration;

    fn tab() -> tty7_core::core::machine::TabId {
        tty7_core::core::machine::TabId::new()
    }

    #[test]
    fn the_first_selection_appears_without_a_crossing() {
        let a = tab();
        let pill = PillTravel::default().advance(Some(a), Some(40.), true);
        assert!(!pill.moving());
        assert_eq!(pill.y(), 40.);
    }

    #[test]
    fn the_pill_clock_is_set_once_per_crossing() {
        let (a, b) = (tab(), tab());
        let mut pill = PillTravel::default().advance(Some(a), Some(40.), true);
        pill = pill.advance(Some(b), Some(200.), true);
        assert!(pill.moving(), "changing rows crosses the list");
        // Every frame of the crossing asks with the same row: the clock must
        // stand. Restarting it here made the pill crawl and run at the frame
        // rate instead of SELECTION_TRAVEL.
        pill = pill.advance(Some(b), Some(200.), true);
        assert!(pill.moving(), "the crossing clock restarted");
        pill.spring.backdate(SELECTION_TRAVEL / 2);
        let mid = pill.y();
        assert!(mid > 40. && mid < 200., "mid-crossing: {mid}");
        // A row re-laid out under a moving pill retargets it without
        // restarting the clock — a fold animates rows above it every frame.
        pill = pill.advance(Some(b), Some(230.), true);
        assert!(pill.moving(), "a moving target restarted the crossing");
        assert_eq!(pill.spring.target(), 230.);
    }

    #[test]
    fn a_landed_pill_snaps_when_its_row_moves() {
        let a = tab();
        let mut pill = PillTravel::default().advance(Some(a), Some(200.), true);
        assert!(!pill.moving());
        pill = pill.advance(Some(a), Some(260.), true);
        assert!(!pill.moving(), "a landed pill does not animate a re-layout");
        assert_eq!(pill.y(), 260.);
    }

    #[test]
    fn a_second_selection_starts_from_where_the_pill_was_drawn() {
        let (a, b, c) = (tab(), tab(), tab());
        let mut pill = PillTravel::default().advance(Some(a), Some(40.), true);
        pill = pill.advance(Some(b), Some(200.), true);
        pill.spring.backdate(SELECTION_TRAVEL / 2);
        let drawn = pill.y();
        pill = pill.advance(Some(c), Some(320.), true);
        assert!(pill.moving());
        assert!(
            (pill.y() - drawn).abs() < 0.5,
            "crossing continued from {} instead of the drawn {drawn}",
            pill.y()
        );
    }

    /// A selection the search filters out stops the crossing: leaving its
    /// clock running would ask for a frame every frame, and when the row comes
    /// back it must be where the pill already is rather than cross to it.
    #[test]
    fn a_hidden_row_lands_the_crossing_and_reappears_in_place() {
        let (a, b, c) = (tab(), tab(), tab());
        let mut pill = PillTravel::default().advance(Some(a), Some(40.), true);
        pill = pill.advance(Some(b), Some(200.), true);
        assert!(pill.moving());
        pill = pill.advance(Some(b), None, true);
        assert!(!pill.moving(), "a hidden pill kept asking for frames");
        assert_eq!(pill.y(), 200.);
        pill = pill.advance(Some(b), Some(200.), true);
        assert!(!pill.moving(), "the pill crossed back into view");
        assert_eq!(pill.y(), 200.);
        // A selection switched while no row was drawn is already in place
        // when the rows return; it must not cross from the last drawn row.
        pill = pill.advance(Some(c), None, true);
        assert!(!pill.moving());
        pill = pill.advance(Some(c), Some(300.), true);
        assert!(!pill.moving(), "a hidden selection crossed into view");
        assert_eq!(pill.y(), 300.);
    }

    /// The Inbox is not a session. While it is on screen the rail must show
    /// no selection at all, and closing it must put the pill back on the tab
    /// the user came from.
    #[gpui::test]
    fn the_inbox_takes_the_selection_off_the_rail(cx: &mut gpui::TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 3);
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
        });
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("sidebar-selection-pill").is_some(),
            "no session was selected before the Inbox opened"
        );
        app.update_in(&mut vcx, |app, window, cx| app.open_todo(window, cx));
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("sidebar-selection-pill").is_none(),
            "a session row kept the pill while the Inbox was on screen"
        );
        app.update_in(&mut vcx, |app, window, cx| app.activate(0, window, cx));
        vcx.run_until_parked();
        let row = vcx.debug_bounds("sidebar-row-0").expect("row 0 is drawn");
        let pill = vcx
            .debug_bounds("sidebar-selection-pill")
            .expect("the tab came back with its selection");
        assert_eq!(pill.top(), row.top(), "pill {pill:?} row {row:?}");
    }

    #[gpui::test]
    fn the_pill_sits_exactly_on_the_selected_row(cx: &mut gpui::TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 3);
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
        });
        vcx.run_until_parked();
        let row = vcx.debug_bounds("sidebar-row-0").expect("row 0 is drawn");
        let pill = vcx
            .debug_bounds("sidebar-selection-pill")
            .expect("the selected row wears the pill");
        // Same box, not merely the same centre: the pill is positioned in the
        // list's content coordinates, which have to line up with the row the
        // list laid out — padding, scroll translation and all.
        assert_eq!(pill.left(), row.left(), "pill {pill:?} row {row:?}");
        assert_eq!(pill.right(), row.right(), "pill {pill:?} row {row:?}");
        assert_eq!(pill.top(), row.top(), "pill {pill:?} row {row:?}");
        assert_eq!(
            pill.size.height, row.size.height,
            "pill {pill:?} row {row:?}"
        );
    }

    /// The pill lives in the list's content coordinates, so a scrolled list
    /// must carry it with its row rather than leave it behind at the viewport.
    #[gpui::test]
    fn the_pill_keeps_its_row_when_the_list_scrolls(cx: &mut gpui::TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 14);
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, cx| {
            app.sidebar_scroll
                .set_offset(gpui::point(px(0.), px(-120.)));
            app.active = 5;
            cx.notify();
        });
        vcx.run_until_parked();
        let row = vcx.debug_bounds("sidebar-row-5").expect("row 5 is drawn");
        let pill = vcx
            .debug_bounds("sidebar-selection-pill")
            .expect("the selected row wears the pill");
        assert_eq!(pill.top(), row.top(), "pill {pill:?} row {row:?}");
        assert_eq!(
            pill.size.height, row.size.height,
            "pill {pill:?} row {row:?}"
        );
    }

    #[test]
    fn without_motion_the_pill_snaps() {
        let (a, b) = (tab(), tab());
        let mut pill = PillTravel::default().advance(Some(a), Some(40.), true);
        pill = pill.advance(Some(b), Some(200.), false);
        assert!(!pill.moving());
        assert_eq!(pill.y(), 200.);
    }
}

#[cfg(test)]
mod rename_surface_tests {
    use super::*;
    use crate::ui::app::test_window::harness_with_tabs;
    use gpui::TestAppContext;

    #[gpui::test]
    fn the_sidebar_context_menu_renames_the_row_it_opened_on(cx: &mut TestAppContext) {
        check_menu_rename(cx, false, false);
    }

    #[gpui::test]
    fn icon_rail_restores_its_width_after_saving_a_rename(cx: &mut TestAppContext) {
        check_menu_rename(cx, true, false);
    }

    #[gpui::test]
    fn icon_rail_restores_its_width_after_cancelling_a_rename(cx: &mut TestAppContext) {
        check_menu_rename(cx, true, true);
    }

    fn check_menu_rename(cx: &mut TestAppContext, compact: bool, cancel: bool) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let compact_width = icon_rest(row_metrics::AVATAR);
        let target = app.update_in(&mut vcx, |app, _, cx| {
            app.tabs[0].name = Some("Current session".into());
            app.tabs[1].name = Some("Original name".into());
            if compact {
                app.sidebar_width.set(compact_width);
            }
            cx.notify();
            app.tabs[1].tree_id.get()
        });
        // Mount the real row menu directly. The dependency's right-click
        // wrapper retains a popup handle after dismissal in the test harness.
        struct MenuHost(gpui::Entity<gpui_component::menu::PopupMenu>);
        impl gpui::Render for MenuHost {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().child(self.0.clone())
            }
        }
        let original_root = vcx.update(|window, cx| {
            let root = window.root::<gpui_component::Root>().unwrap().unwrap();
            let previous = cx.focus_handle();
            let menu = gpui_component::menu::PopupMenu::build(window, cx, |menu, window, cx| {
                Tty7App::tab_context_menu(menu, target, true, &app.downgrade(), window, cx)
                    .action_context(previous)
            });
            let focus = gpui::Focusable::focus_handle(menu.read(cx), cx);
            window.replace_root(cx, |_, _| MenuHost(menu));
            focus.focus(window, cx);
            root
        });
        vcx.run_until_parked();
        // The menu must keep targeting the same tab even if its index changes.
        app.update(&mut vcx, |app, _| {
            app.tabs.swap(0, 1);
            app.active = 1;
        });
        vcx.simulate_keystrokes("down enter");
        vcx.update(|window, cx| {
            window.replace_root(cx, |window, cx| {
                gpui_component::Root::new(app.clone(), window, cx)
            });
        });
        drop(original_root);
        vcx.run_until_parked();

        app.update_in(&mut vcx, |app, window, cx| {
            let rename = app.renaming.as_ref().expect("menu opens rename");
            assert!(rename.on_sidebar());
            assert_eq!(rename.tab, target);
            assert_eq!(rename.input.read(cx).value().as_ref(), "Original name");
            assert!(gpui::Focusable::focus_handle(rename.input.read(cx), cx).is_focused(window));
            if compact {
                assert!(!icon_only(app.sidebar_px(window, cx), row_metrics::AVATAR));
                assert_eq!(app.sidebar_width.get(), compact_width);
            }
        });
        let editor = vcx
            .debug_bounds("sidebar-rename-0")
            .expect("target editor is drawn");
        let row = vcx
            .debug_bounds("sidebar-row-0")
            .expect("target row is drawn");
        assert!(editor.size.width > px(0.) && row.contains(&editor.center()));
        assert!(vcx.debug_bounds("sidebar-rename-1").is_none());
        app.update_in(&mut vcx, |app, window, cx| {
            let input = app.renaming.as_ref().unwrap().input.clone();
            input.update(cx, |state, cx| {
                state.set_value("Renamed session", window, cx)
            });
        });
        vcx.simulate_keystrokes(if cancel { "escape" } else { "enter" });
        app.update_in(&mut vcx, |app, window, cx| {
            assert!(app.renaming.is_none());
            assert_eq!(app.tabs[1].name.as_deref(), Some("Current session"));
            let expected = if cancel {
                "Original name"
            } else {
                "Renamed session"
            };
            assert_eq!(app.tabs[0].name.as_deref(), Some(expected));
            if compact {
                assert_eq!(app.sidebar_px(window, cx), compact_width);
                assert_eq!(app.sidebar_width.get(), compact_width);
            }
        });
    }

    /// A double-click on the rail's name starts a rename there, and nowhere
    /// else; the first half of the gesture is what makes the row active.
    #[gpui::test]
    fn double_clicking_a_session_name_opens_the_box_in_the_rail(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();
        let tab_id = app.read_with(&vcx, |app, _| app.tabs[1].tree_id.get());
        let label = vcx
            .debug_bounds("sidebar-label-1")
            .expect("the second session's name is drawn");
        let at = label.center();
        vcx.simulate_event(MouseDownEvent {
            position: at,
            modifiers: gpui::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        vcx.simulate_event(MouseUpEvent {
            position: at,
            modifiers: gpui::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        vcx.run_until_parked();

        app.update(&mut vcx, |app, _| {
            let r = app
                .renaming
                .as_ref()
                .expect("double-clicking a name opens rename");
            assert!(r.on_sidebar(), "the box belongs to the rail row");
            assert!(!r.on_tab_strip());
            assert_eq!(r.tab, app.tabs[1].tree_id.get());
            assert_eq!(app.active, 1, "the row being renamed is the active tab");
        });
        // The click has to reach the row so the press it armed on mouse-down
        // is released; otherwise the row stays squished under the open box.
        std::thread::sleep(std::time::Duration::from_millis(120));
        app.read_with(&vcx, |app, _| {
            assert!(
                app.sidebar_row_motion.press(tab_id).is_none(),
                "the row is not left pressed"
            );
        });
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;
    use crate::ui::app::test_window::harness_with_tabs;
    use crate::ui::sidebar_preview::PREVIEW_DELAY;
    use gpui::TestAppContext;
    use std::time::Duration;

    fn advance(vcx: &mut gpui::VisualTestContext, duration: Duration) {
        vcx.executor().advance_clock(duration);
        vcx.run_until_parked();
    }

    /// The real GPUI timer opens the card at one second, not a tick earlier.
    #[gpui::test]
    fn resting_on_a_row_opens_the_preview(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();

        let row = vcx
            .debug_bounds("sidebar-row-0")
            .expect("the first row is drawn")
            .center();
        vcx.simulate_mouse_move(row, None, gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(
            app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()),
            "the row's second starts on hover"
        );
        let tick = Duration::from_millis(1);
        advance(&mut vcx, PREVIEW_DELAY - tick);
        assert!(vcx.debug_bounds("sidebar-preview").is_none());
        assert!(app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()));

        advance(&mut vcx, tick);
        let card = vcx
            .debug_bounds("sidebar-preview")
            .expect("a second on the row opens the card");
        assert!(
            card.left() > row.x,
            "the card hangs beside the row, not over it"
        );
    }

    #[gpui::test]
    fn an_open_preview_follows_the_next_row_and_survives_moving_into_the_card(
        cx: &mut TestAppContext,
    ) {
        let (_, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();
        let first = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        let second = vcx.debug_bounds("sidebar-row-1").unwrap().center();
        vcx.simulate_mouse_move(first, None, gpui::Modifiers::none());
        vcx.run_until_parked();
        advance(&mut vcx, PREVIEW_DELAY);
        let start = vcx.debug_bounds("sidebar-preview").unwrap();
        vcx.simulate_mouse_move(second, None, gpui::Modifiers::none());
        vcx.run_until_parked();
        advance(&mut vcx, Duration::from_millis(179));
        assert_eq!(vcx.debug_bounds("sidebar-preview"), Some(start));
        advance(&mut vcx, Duration::from_millis(1));
        let followed = vcx
            .debug_bounds("sidebar-preview")
            .expect("the card stays open");
        assert!(followed.top() > start.top());
        vcx.simulate_mouse_move(followed.center(), None, gpui::Modifiers::none());
        vcx.run_until_parked();
        advance(&mut vcx, PREVIEW_DELAY);
        assert!(vcx.debug_bounds("sidebar-preview").is_some());
        vcx.simulate_mouse_move(
            gpui::point(px(640.), px(12.)),
            None,
            gpui::Modifiers::none(),
        );
        vcx.run_until_parked();
        advance(&mut vcx, Duration::from_millis(120));
        assert!(vcx.debug_bounds("sidebar-preview").is_none());
    }

    #[gpui::test]
    fn leaving_the_window_or_using_the_keyboard_cancels_preview(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();
        let row = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        for exit_window in [true, false] {
            for already_open in [false, true] {
                // Stay on the same row; a new mouse move can rearm the preview.
                vcx.simulate_mouse_move(row, None, gpui::Modifiers::none());
                if already_open {
                    advance(&mut vcx, PREVIEW_DELAY);
                    assert!(vcx.debug_bounds("sidebar-preview").is_some());
                } else {
                    assert!(app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()));
                }
                if exit_window {
                    vcx.simulate_event(gpui::MouseExitEvent {
                        position: row,
                        ..Default::default()
                    });
                } else {
                    vcx.simulate_keystrokes("escape");
                }
                assert!(!app.update(&mut vcx, |app, _| app.sidebar_preview.active()));
                advance(&mut vcx, PREVIEW_DELAY);
                assert!(vcx.debug_bounds("sidebar-preview").is_none());
            }
        }
    }

    #[gpui::test]
    fn leaving_and_reentering_between_frames_restarts_the_preview_timer(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.run_until_parked();
        let row = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        vcx.simulate_mouse_move(row, None, gpui::Modifiers::none());
        let elapsed = Duration::from_millis(900);
        advance(&mut vcx, elapsed);
        assert!(app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()));

        // Dispatch through the same painted frame: no render can observe the
        // intermediate window hover state or repair the old timer for us.
        vcx.update(|window, cx| {
            window.dispatch_event(
                gpui::PlatformInput::MouseExited(gpui::MouseExitEvent {
                    position: row,
                    ..Default::default()
                }),
                cx,
            );
            window.dispatch_event(
                gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position: row,
                    pressed_button: None,
                    modifiers: gpui::Modifiers::none(),
                }),
                cx,
            );
        });
        vcx.run_until_parked();
        let tick = Duration::from_millis(1);
        advance(&mut vcx, PREVIEW_DELAY - tick);
        assert!(vcx.debug_bounds("sidebar-preview").is_none());
        assert!(app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()));
        advance(&mut vcx, tick);
        assert!(vcx.debug_bounds("sidebar-preview").is_some());
    }

    #[gpui::test]
    fn leaving_before_the_first_hover_frame_restarts_the_preview_timer(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.run_until_parked();
        let row = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        let preview = app.read_with(&vcx, |app, _| app.sidebar_preview.clone());
        vcx.update(|window, cx| {
            let enter = || {
                gpui::PlatformInput::MouseMove(gpui::MouseMoveEvent {
                    position: row,
                    pressed_button: None,
                    modifiers: gpui::Modifiers::none(),
                })
            };
            window.dispatch_event(enter(), cx);
            assert!(preview.waiting());
            window.dispatch_event(
                gpui::PlatformInput::MouseExited(gpui::MouseExitEvent::default()),
                cx,
            );
            assert!(!preview.waiting());
            window.dispatch_event(enter(), cx);
            assert!(preview.waiting());
        });
        vcx.run_until_parked();
        let tick = Duration::from_millis(1);
        advance(&mut vcx, PREVIEW_DELAY - tick);
        assert!(vcx.debug_bounds("sidebar-preview").is_none());
        advance(&mut vcx, tick);
        assert!(vcx.debug_bounds("sidebar-preview").is_some());
    }

    #[gpui::test]
    fn clicking_a_row_then_moving_within_it_rearms_the_preview(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.run_until_parked();
        let row = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        vcx.simulate_mouse_move(row, None, gpui::Modifiers::none());
        advance(&mut vcx, PREVIEW_DELAY);
        assert!(vcx.debug_bounds("sidebar-preview").is_some());
        vcx.simulate_click(row, gpui::Modifiers::none());
        assert!(vcx.debug_bounds("sidebar-preview").is_none());
        vcx.simulate_mouse_move(
            row + gpui::point(px(2.), px(0.)),
            None,
            gpui::Modifiers::none(),
        );
        assert!(app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()));
        advance(&mut vcx, PREVIEW_DELAY);
        assert!(vcx.debug_bounds("sidebar-preview").is_some());
    }

    #[gpui::test]
    fn scrolling_cancels_pending_and_open_previews(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 18);
        vcx.run_until_parked();
        let row = vcx.debug_bounds("sidebar-row-0").unwrap().center();
        vcx.simulate_mouse_move(row, None, gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: row,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-48.))),
            ..Default::default()
        });
        vcx.run_until_parked();
        assert!(!app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()));
        advance(&mut vcx, PREVIEW_DELAY);
        assert!(vcx.debug_bounds("sidebar-preview").is_none());

        // Start another hover after the scroll, without moving the original row back.
        vcx.simulate_mouse_move(
            gpui::point(px(640.), px(12.)),
            None,
            gpui::Modifiers::none(),
        );
        let row = vcx.debug_bounds("sidebar-row-2").unwrap().center();
        vcx.simulate_mouse_move(row, None, gpui::Modifiers::none());
        vcx.run_until_parked();
        advance(&mut vcx, PREVIEW_DELAY);
        assert!(vcx.debug_bounds("sidebar-preview").is_some());
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position: row,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-48.))),
            ..Default::default()
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-preview").is_none());
    }

    #[gpui::test]
    fn closing_the_source_tab_or_sidebar_clears_the_preview(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        vcx.run_until_parked();
        for close_tab in [true, false] {
            vcx.simulate_mouse_move(
                gpui::point(px(640.), px(12.)),
                None,
                gpui::Modifiers::none(),
            );
            let row = vcx.debug_bounds("sidebar-row-1").unwrap().center();
            vcx.simulate_mouse_move(row, None, gpui::Modifiers::none());
            vcx.run_until_parked();
            advance(&mut vcx, PREVIEW_DELAY);
            assert!(vcx.debug_bounds("sidebar-preview").is_some());
            app.update(&mut vcx, |app, cx| {
                if close_tab {
                    app.tabs.remove(1);
                } else {
                    app.sidebar_collapsed = true;
                }
                cx.notify();
            });
            vcx.run_until_parked();
            assert!(vcx.debug_bounds("sidebar-preview").is_none());
            assert!(!app.update(&mut vcx, |app, _| app.sidebar_preview.active()));
        }
    }

    #[gpui::test]
    fn opening_a_modal_cancels_a_pending_or_visible_preview(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();
        for already_open in [false, true] {
            vcx.simulate_mouse_move(
                gpui::point(px(640.), px(12.)),
                None,
                gpui::Modifiers::none(),
            );
            let row = vcx.debug_bounds("sidebar-row-0").unwrap().center();
            vcx.simulate_mouse_move(row, None, gpui::Modifiers::none());
            vcx.run_until_parked();
            if already_open {
                advance(&mut vcx, PREVIEW_DELAY);
                assert!(vcx.debug_bounds("sidebar-preview").is_some());
            } else {
                assert!(app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()));
            }
            app.update_in(&mut vcx, |app, window, cx| {
                app.open_worktree_prompt(
                    tty7_core::host::local::LocalHost::new(),
                    PathBuf::from("repo"),
                    crate::core::worktree::WorktreeDefaults {
                        name: "preview-test".into(),
                        base: "main".into(),
                        dir: "repo/worktrees/preview-test".into(),
                    },
                    window,
                    cx,
                );
            });
            advance(&mut vcx, PREVIEW_DELAY);
            assert!(vcx.debug_bounds("sidebar-preview").is_none());
            assert!(!app.update(&mut vcx, |app, _| app.sidebar_preview.active()));
            app.update(&mut vcx, |app, cx| {
                app.worktree_prompt = None;
                cx.notify();
            });
            vcx.run_until_parked();
        }
    }

    /// A pane no agent drives — a plain shell, an SSH login, one still
    /// connecting — has no state to report and used to leave its column blank.
    /// It wears a hollow ring now: the same 7px mark in the same slot, empty
    /// inside, so the row's trailing end still reads as a column.
    #[gpui::test]
    fn a_shell_row_wears_a_hollow_ring(cx: &mut TestAppContext) {
        let (_app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        vcx.run_until_parked();

        let ring = vcx
            .debug_bounds("sidebar-shell-ring")
            .expect("a row with no agent marks its own column");
        assert_eq!(
            ring.size,
            gpui::size(px(7.), px(7.)),
            "the size of a state dot"
        );
        assert!(
            vcx.debug_bounds("sidebar-status-0").is_some(),
            "and it sits in the row's status slot, where a state would"
        );
    }

    /// Crossing the rail on the way somewhere else never opens anything.
    #[gpui::test]
    fn leaving_before_the_second_cancels_the_preview(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        vcx.run_until_parked();

        let row = vcx
            .debug_bounds("sidebar-row-0")
            .expect("the first row is drawn")
            .center();
        vcx.simulate_mouse_move(row, None, gpui::Modifiers::none());
        vcx.run_until_parked();
        advance(&mut vcx, Duration::from_millis(400));
        assert!(app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()));
        vcx.simulate_mouse_move(
            gpui::point(px(600.), px(12.)),
            None,
            gpui::Modifiers::none(),
        );
        vcx.run_until_parked();
        assert!(!app.update(&mut vcx, |app, _| app.sidebar_preview.waiting()));
        advance(&mut vcx, PREVIEW_DELAY);

        assert!(
            vcx.debug_bounds("sidebar-preview").is_none(),
            "the second was cut short, so no card"
        );
    }
}
