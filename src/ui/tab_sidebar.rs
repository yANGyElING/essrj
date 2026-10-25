use gpui::{
    Animation, AnimationExt as _, Bounds, Context, MouseButton, MouseMoveEvent, MouseUpEvent,
    Pixels, Window, canvas, div, ease_out_quint, linear_color_stop, linear_gradient, prelude::*,
    px,
};
use gpui_component::button::Button;
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use gpui_component::{ActiveTheme as _, Icon, IconName, h_flex, v_flex};
use std::cell::Cell;
use std::rc::Rc;

use std::path::{Path, PathBuf};

use crate::core::config::{Config, SidebarGrouping};
use crate::core::group_key::GroupKey;
use crate::terminal::git_status::GitStatusCache;
use crate::ui::app::{SidebarGroupCloseConfirm, TITLE_BAR_HEIGHT, Tty7App};
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::right_panel::RESIZE_HANDLE_WIDTH;
use crate::ui::sidebar_agents::SubagentMark;
pub(crate) use crate::ui::sidebar_rules::collapse_key;
use crate::ui::sidebar_rules::{resolved_group, sidebar_sections};

pub(crate) const MIN_SIDEBAR_WIDTH: f32 = 180.;

/// Keep single-line editor geometry in pixels. `Input::h` only controls
/// multiline editors; the Styled override is applied after the rem defaults.
pub(crate) fn sidebar_inline_input(
    input: gpui_component::input::Input,
    family: gpui::SharedString,
    font_size: f32,
    line_height: f32,
    padding: f32,
) -> gpui_component::input::Input {
    gpui::Styled::h(input, px((line_height + padding * 2.).max(24.)))
        .font_family(family)
        .text_size(px(font_size))
        .line_height(px(line_height))
        .py(px(padding))
}

const GRAB_HANDLE_W: f32 = 48.;

/// The demo's flush packing: rows and group headers sit directly on
/// each other, no gutter — "VISUAL_DENSITY: 6, packed". Kept as a constant
/// (rather than deleting the `gap` calls) because the reorder math
/// reads the same spacing the layout draws.
pub(crate) const ROW_GAP: f32 = 0.;

/// The dissolve band where the sidebar's scrolling sections end
/// (demo-modelbar-fade.html, T1): 28px — about 80% of a row — in which
/// content sinks into the rail's own surface instead of meeting the model
/// bar with a hard cut. The band is painted over the sections and under
/// the bar; it carries no handlers, so rows beneath it stay clickable.
const BOTTOM_FADE: f32 = 28.;

/// Shared timer for the unchanged strip ramp and the sidebar's two-level
/// badge clock. Waiting rows are static and never request activity frames.
const ACTIVITY_PHASE_MS: u64 = 50;

/// One breath, up and back down, for every phase-driven indicator except the
/// working badge — see [`BADGE_BREATH_MS`].
pub(crate) const BREATH_MS: u64 = 2000;

/// The working badge's own breath, and the reference's: one bright/dim cycle a
/// second, the rate the stylesheet animates at. It rides the same shared ramp as
/// everything else and simply takes two cycles per ramp, so the coarse
/// [`ACTIVITY_PHASE_MS`] tick still lands twenty samples on every breath —
/// enough that an eased ramp reads as a lamp rising and falling, and half the
/// repaints a dedicated one-second clock would cost.
pub(crate) const BADGE_BREATH_MS: u64 = 1000;

/// One full turn of the running row's arc glyph. The same one-second
/// beat the reference stylesheet spins its loader at — and the same
/// [`ACTIVITY_PHASE_MS`] tick lands twenty samples on every turn, so
/// the rotation reads as motion instead of a stepped sweep.
pub(crate) const RUNNING_SPIN_MS: u64 = 1000;

/// Only an uncounted working badge moves. An unread count covers the live
/// badge, and waiting attention uses a static row hint.
fn sidebar_phase_status(
    _row_visible: bool,
    _attention: Option<crate::core::cli_agent::AgentStatus>,
    count: usize,
    status: Option<crate::core::cli_agent::AgentStatus>,
) -> Option<crate::core::cli_agent::AgentStatus> {
    use crate::core::cli_agent::AgentStatus;
    if count == 0 && status == Some(AgentStatus::Working) {
        status
    } else {
        None
    }
}

fn sidebar_activity_needed(
    _sidebar_open: bool,
    mut statuses: impl Iterator<Item = (bool, Option<crate::core::cli_agent::AgentStatus>)>,
) -> bool {
    use crate::core::cli_agent::AgentStatus;
    statuses.any(|(visible, status)| visible && status == Some(AgentStatus::Working))
}

/// One group's fold still moving on screen: which group, which way, and
/// which toggle started it. While it lives, the group's sessions ride in an
/// animated slot (shrinking away under the header, or growing in); when it
/// is retired the collapsed group renders nothing under its header and the
/// expanded one renders its rows plainly.
#[derive(Clone, Debug)]
pub(crate) struct SidebarGroupFold {
    pub(crate) key: Option<PathBuf>,
    pub(crate) collapsing: bool,
    pub(crate) generation: u64,
}

impl Tty7App {
    /// Whether the tab rail is on screen — the same three conditions `render`
    /// assembles the layout from, in one place the panel opposite can ask.
    pub(crate) fn sidebar_open(&self, cx: &gpui::App) -> bool {
        cx.global::<Config>().tab_bar_position == crate::core::config::TabBarPosition::Left
            && !self.tabs.is_empty()
            && !self.sidebar_collapsed
    }

    /// What the right panel has reserved, from the sidebar's point of view.
    pub(crate) fn right_panel_floor(&self, window: &Window, cx: &gpui::App) -> f32 {
        if self.right_panel_open(cx) {
            self.right_panel_min_px(window, cx)
        } else {
            0.
        }
    }

    pub(crate) fn sidebar_max_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        crate::ui::app::side_panel_max(
            window.viewport_size().width.as_f32(),
            MIN_SIDEBAR_WIDTH,
            self.right_panel_floor(window, cx) + self.document_floor(cx),
        )
    }

    /// How wide the sidebar is drawn, given the live cell and the cap the rest
    /// of the window leaves it. Read here rather than clamped at each caller so
    /// the document column's budget and the sidebar itself can never disagree
    /// about how much width is already spoken for.
    pub(crate) fn sidebar_px(&self, window: &Window, cx: &gpui::App) -> f32 {
        self.sidebar_width
            .get()
            .clamp(MIN_SIDEBAR_WIDTH, self.sidebar_max_px(window, cx))
    }

    /// Activity frames for visible working badges; waiting-row hints are static.
    /// Recent's fold transition is independently driven by sidebar_recent_area.
    fn activity_phase_needed(&self, cx: &gpui::App) -> bool {
        if !crate::ui::tab_strip::badge_motion_enabled() {
            return false;
        }
        // Pane target marks use the same 2200ms phase, including idle shells.
        if self
            .tabs
            .get(self.active)
            .is_some_and(|tab| !tab.pane.leaves().is_empty())
        {
            return true;
        }
        // The viewer uses the same badge phase even when its host is idle
        // and both navigation surfaces are hidden.
        if self.tabs.get(self.active).is_some_and(|tab| {
            tab.subagent_view
                .as_ref()
                .is_some_and(|view| view.feed.running)
        }) {
            return true;
        }
        if self
            .live_subagent_trees(cx)
            .iter()
            .any(|tree| {
                tree.kids
                    .iter()
                    .any(|kid| matches!(kid.mark, SubagentMark::Running))
            })
        {
            return true;
        }
        let sidebar_open = self.sidebar_open(cx);
        let strip_open =
            cx.global::<Config>().tab_bar_position == crate::core::config::TabBarPosition::Top;
        let keys = self.sidebar_group_keys(cx);
        sidebar_activity_needed(
            sidebar_open,
            self.tabs.iter().enumerate().map(|(index, tab)| {
                let row_visible = sidebar_open
                    && keys.get(index).is_some_and(|key| {
                        !self.sidebar_group_collapsed(key, cx)
                            || self
                                .sidebar_group_fold
                                .as_ref()
                                .is_some_and(|fold| fold.key == *key)
                    });
                let status = sidebar_phase_status(
                    row_visible,
                    tab.agent_attention_unread_status(cx),
                    tab.agent_attention_count(cx),
                    tab.agent_status(cx),
                );
                (row_visible || strip_open, status)
            }),
        )
    }

    pub(crate) fn subagent_clock_needed(&self, cx: &gpui::App) -> bool {
        self.tabs.iter().any(|tab| {
            tab.pane.leaves().iter().any(|leaf| {
                leaf.terminal().is_some_and(|t| {
                    let view = t.read(cx);
                    // A stale row is frozen at its cutoff — it must not keep
                    // the 1s clock (and its own elapsed) alive forever.
                    view.subagents().is_some_and(|s| {
                        s.runs.iter().any(|r| r.status.running())
                    }) && view.subagents_stale_cutoff().is_none()
                })
            })
        })
    }

    pub(crate) fn ensure_sidebar_activity_timer(&self, cx: &mut Context<Self>) {
        let needed = self.activity_phase_needed(cx) || self.subagent_clock_needed(cx);
        if !needed || self.sidebar_activity_timer_armed.replace(true) {
            return;
        }
        cx.spawn(async move |this, cx| {
            loop {
                let interval = this
                    .update(cx, |this, cx| {
                        // The subagent clock is not just a text tick any more:
                        // a running child row wears the spinning arc, so it
                        // needs the animation cadence too.
                        if this.activity_phase_needed(cx) || this.subagent_clock_needed(cx) {
                            ACTIVITY_PHASE_MS
                        } else {
                            1000
                        }
                    })
                    .unwrap_or(1000);
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(interval))
                    .await;
                let keep_running = this
                    .update(cx, |this, cx| {
                        let animated = this.activity_phase_needed(cx);
                        let needed = animated || this.subagent_clock_needed(cx);
                        if !needed {
                            // Reset rather than left where it stopped: the
                            // next run of indicators starts from the same
                            // point in the breath instead of resuming mid-swell.
                            this.sidebar_activity_phase.set(0.);
                            this.sidebar_badge_phase.set(0.);
                            this.pane_target_phase.set(0.);
                            // The arc glyph picks up where it stopped too — a
                            // spinner that reappears mid-turn reads as though
                            // the last turn never ended.
                            this.sidebar_running_phase.set(0.);
                            this.sidebar_activity_timer_armed.set(false);
                            return false;
                        }
                        let phase = this.sidebar_activity_phase.get()
                            + if animated {
                                ACTIVITY_PHASE_MS as f32 / BREATH_MS as f32
                            } else {
                                0.
                            };
                        this.sidebar_activity_phase.set(phase % 1.);
                        let badge_phase = this.sidebar_badge_phase.get()
                            + if animated {
                                ACTIVITY_PHASE_MS as f32
                                    / crate::ui::presets::SIDEBAR_BADGE_BREATH_MS as f32
                            } else {
                                0.
                            };
                        this.sidebar_badge_phase.set(badge_phase % 1.);
                        this.pane_target_phase.set(
                            (this.pane_target_phase.get()
                                + if animated {
                                    ACTIVITY_PHASE_MS as f32 / 2200.
                                } else {
                                    0.
                                })
                                % 1.,
                        );
                        // The running arc's spin rides the same tick: unlike the
                        // breaths it only ever advances, so a working tab says
                        // "in motion" with the one shape that cannot say it at rest.
                        // A running subagent's arc spins on it too — one arc
                        // language across the whole sidebar.
                        let running_phase = this.sidebar_running_phase.get()
                            + if needed {
                                ACTIVITY_PHASE_MS as f32 / RUNNING_SPIN_MS as f32
                            } else {
                                0.
                            };
                        this.sidebar_running_phase.set(running_phase % 1.);
                        this.refresh_subagents(cx);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_running {
                    break;
                }
            }
        })
        .detach();
    }

    /// Whether a sidebar workspace group is folded shut on screen. Read
    /// off the config, not a runtime set: a fold is a saved preference, and
    /// the config watcher keeps a hand edit honest without a second source
    /// of truth to sync.
    pub(crate) fn sidebar_group_collapsed(&self, key: &Option<PathBuf>, cx: &gpui::App) -> bool {
        cx.global::<Config>()
            .sidebar_collapsed_groups
            .contains(&collapse_key(key))
    }

    /// Fold a group open or shut: write the preference to the config (a
    /// group folded away today should still be shut tomorrow), bump that
    /// group's generation (its chevron and fold animate from this, not from
    /// a global counter, so a settled group's chevron never replays its
    /// turn because a different group toggled), and start the one-transition
    /// fold slot.
    pub(crate) fn toggle_sidebar_group(&mut self, key: Option<PathBuf>, cx: &mut Context<Self>) {
        let id = collapse_key(&key);
        let collapsing = !cx.global::<Config>().sidebar_collapsed_groups.contains(&id);
        self.update_config(cx, |cfg| {
            match cfg.sidebar_collapsed_groups.iter().position(|p| *p == id) {
                Some(at) => {
                    cfg.sidebar_collapsed_groups.remove(at);
                }
                None => cfg.sidebar_collapsed_groups.push(id),
            }
        });
        if !collapsing {
            // Expanding by the band is the group's "viewed" moment: every
            // session's one-shot AUTO attention inside is consumed, so the
            // badge does not come back when the group folds again — only
            // new attention re-arms it. Manual unread pins are the
            // exemption: they mean "come back later" and keep counting
            // until the tab is actually revisited. (A tab activated from
            // elsewhere — ⌘N, Recent, the switcher — unfolds its group as
            // a side effect and consumes only its own attention.)
            let keys = self.sidebar_group_keys(cx);
            for (i, tab_key) in keys.iter().enumerate() {
                if *tab_key == key {
                    self.mark_tab_attention_read(i, false, cx);
                }
            }
        }
        let generation = *self
            .sidebar_groups_gen
            .entry(key.clone())
            .and_modify(|g| *g += 1)
            .or_insert(1);
        self.start_sidebar_group_fold(key, collapsing, generation, cx);
        cx.notify();
    }

    /// Keep a moving slot under a toggling group's header for one
    /// transition so the sessions slide rather than pop. Like Recent,
    /// a test window stands down animation to keep geometry deterministic.
    pub(crate) fn start_sidebar_group_fold(
        &mut self,
        key: Option<PathBuf>,
        collapsing: bool,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        if cfg!(test) {
            return;
        }
        let retire_key = key.clone();
        self.sidebar_group_fold = Some(SidebarGroupFold {
            key,
            collapsing,
            generation,
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(
                    crate::ui::tab_strip::TRANSITION_MS,
                ))
                .await;
            let _ = this.update(cx, |this, cx| {
                // Retire this fold only if it is still this one: another
                // toggle of the same group replaced it, and the newer
                // motion owns the slot now.
                if this
                    .sidebar_group_fold
                    .as_ref()
                    .is_some_and(|f| f.key == retire_key && f.generation == generation)
                {
                    this.sidebar_group_fold = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The repo-group context menu: the header's right-click, built the way
    /// `tab_context_menu` builds the rows'. Five items in three bands —
    /// rename + new tab, open externally, close — carried by the same
    /// `PopupMenu`, so every visual is the tab menu's.
    ///
    /// `tabs` are the group's members as the header laid them out; only the
    /// count is read (for the close hint) — the ✓ re-derives members
    /// itself, so a stale list can only miscount, never close the wrong
    /// tabs.
    pub(crate) fn repo_context_menu(
        menu: PopupMenu,
        key: &Path,
        tabs: &[usize],
        app: &gpui::WeakEntity<Self>,
        window: &Window,
        cx: &gpui::App,
    ) -> PopupMenu {
        let Some(entity) = app.upgrade() else {
            return menu;
        };
        let this = entity.read(cx);
        // Whether the group lives on this machine. The key is a bare path —
        // it says nothing about which host holds it — so the answer comes
        // off the group's representative tab: a managed SSH/WSL pane's
        // "repo root" is a directory on the far side, and nothing here can
        // open it locally or spawn a shell into it.
        let local = tabs
            .first()
            .and_then(|&i| this.tabs.get(i))
            .and_then(|tab| tab.pane.focused_or_first(window, cx))
            .map_or(true, |leaf| leaf.read(cx).remote_context().is_none());
        let mut menu = menu.min_w(px(200.)).item(
            PopupMenuItem::new(t(L10nKey::RepoMenuRename))
                .icon(Icon::empty().path("icons/pencil.svg"))
                .on_click({
                    let app = app.clone();
                    let key = key.to_path_buf();
                    move |_, window, cx| {
                        let _ = app.update(cx, |this, cx| {
                            this.start_repo_rename(key.clone(), window, cx)
                        });
                    }
                }),
        );
        if local {
            menu = menu
                .item(
                    PopupMenuItem::new(t(L10nKey::RepoMenuNewTab))
                        .icon(Icon::empty().path("icons/plus.svg"))
                        .on_click({
                            let app = app.clone();
                            let key = key.to_path_buf();
                            move |_, window, cx| {
                                let _ = app.update(cx, |this, cx| {
                                    this.new_tab_at(key.clone(), window, cx)
                                });
                            }
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t(L10nKey::RepoMenuOpenInExplorer))
                        .icon(Icon::empty().path("icons/folder-open.svg"))
                        .on_click({
                            let key = key.to_path_buf();
                            move |_, _, _| {
                                crate::ui::app::open_in_file_manager(&key);
                            }
                        }),
                );
            if cfg!(windows) {
                menu = menu.item(
                    PopupMenuItem::new(t(L10nKey::RepoMenuOpenInTerminal))
                        .icon(Icon::empty().path("icons/terminal.svg"))
                        .on_click({
                            let key = key.to_path_buf();
                            move |_, window, cx| {
                                crate::ui::app::open_in_windows_terminal(&key, window, cx);
                            }
                        }),
                );
            }
        }
        menu.separator().item(
            PopupMenuItem::new(t(L10nKey::RepoMenuClose))
                .icon(IconName::Close)
                .on_click({
                    let app = app.clone();
                    let key = key.to_path_buf();
                    let tabs = tabs.to_vec();
                    move |_, _, cx| {
                        let _ = app.update(cx, |this, cx| {
                            this.ask_before_closing_group(Some(key.clone()), &tabs, cx)
                        });
                    }
                }),
        )
    }

    /// Raise the group header's close question. One at a time, so a pending
    /// tab question retires first — and `ask_before_closing` retires this
    /// one, the same bargain both ways.
    pub(crate) fn ask_before_closing_group(
        &mut self,
        key: Option<PathBuf>,
        tabs: &[usize],
        cx: &mut Context<Self>,
    ) {
        self.sidebar_close_confirm = None;
        self.sidebar_group_close_confirm = Some(SidebarGroupCloseConfirm {
            key,
            hint: t_fmt(L10nKey::RepoCloseHint, &[("n", &tabs.len().to_string())]),
        });
        cx.notify();
    }

    pub(crate) fn cancel_sidebar_group_close(
        &mut self,
        key: Option<&Path>,
        cx: &mut Context<Self>,
    ) {
        if self
            .sidebar_group_close_confirm
            .as_ref()
            .is_some_and(|confirm| confirm.key.as_deref() == key)
        {
            self.sidebar_group_close_confirm = None;
            cx.notify();
        }
    }

    /// The ✓ on a group header's inline confirm. Members are re-derived
    /// here rather than carried from when the question was raised: tabs may
    /// have come or gone while it sat open, and indices age fast.
    pub(crate) fn confirm_sidebar_group_close(
        &mut self,
        key: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(confirm) = self.sidebar_group_close_confirm.take() else {
            return;
        };
        if confirm.key.as_deref() != key {
            self.sidebar_group_close_confirm = Some(confirm);
            return;
        }
        let group_tabs: Vec<usize> = self
            .sidebar_group_keys(cx)
            .into_iter()
            .enumerate()
            .filter(|(_, k)| k.as_deref() == key)
            .map(|(i, _)| i)
            .collect();
        self.close_sidebar_group_tabs(group_tabs, true, window, cx);
    }

    pub(crate) fn tab_sidebar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.ensure_sidebar_activity_timer(cx);
        let width = self.sidebar_px(window, cx);
        let sidebar_size = cx.global::<Config>().sidebar_font_size;
        let sidebar_scale = sidebar_size / crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT;
        let sidebar_family = cx
            .global::<Config>()
            .sidebar_font_family
            .clone()
            .map(gpui::SharedString::from)
            .unwrap_or_else(|| crate::ui::theme::stock_ui_font(cx));
        let tabs_area = self.sidebar_tab_list(sidebar_family.clone(), sidebar_scale, window, cx);

        let controls = h_flex()
            .flex_shrink_0()
            .h(px(TITLE_BAR_HEIGHT))
            .border_b_1()
            .border_color(cx.theme().transparent)
            .items_center()
            .justify_end()
            .gap(px(2.))
            .pr(px(crate::ui::app::tile_trailing_inset()))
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
                div()
                    .occlude()
                    .flex_shrink_0()
                    .child(self.new_tab_button("sidebar-add", cx)),
            )
            .child(
                div().occlude().flex_shrink_0().child(
                    crate::ui::tab_strip::chrome_tile(
                        Button::new("sidebar-collapse")
                            .icon(Icon::empty().path("icons/panel-left.svg")),
                        false,
                        cx,
                    )
                    .rounded_lg()
                    .tooltip(crate::ui::tab_strip::chord_hint(
                        t(L10nKey::TabTooltipHideSidebar),
                        "ToggleLeftPanel",
                        cx,
                    ))
                    .on_click(cx.listener(|this, _, _window, cx| this.toggle_left_panel(cx))),
                ),
            );
        // The demo's ws-head band: 12px of air above the trigger, 10px below
        // and beside it — the one place the sidebar breathes before the packed
        // tab list starts.
        let workspace_head = h_flex()
            .w(px(width - 1.))
            .flex_shrink_0()
            .pl(px(10.))
            .pr(px(10.))
            .pt(px(12.))
            .pb(px(10.))
            .child(self.workspace_head(sidebar_family.clone(), sidebar_scale, cx));

        let agents_area =
            self.sidebar_agents_area(sidebar_family.clone(), sidebar_scale, window, cx);
        let recent_area =
            self.sidebar_recent_area(sidebar_family.clone(), sidebar_scale, window, cx);
        // A folded section keeps its caption on screen, but the column's slack
        // would otherwise hang underneath it and leave the caption floating in
        // the middle of the rail. An elastic gap ahead of the folded caption
        // carries that slack instead, so a folded section reads as a footer at
        // the foot of the sidebar — both of them stacked when both are folded.
        // A folded Agents under an expanded Recent is the one case a gap
        // cannot fix: Recent grows into the slack, so the folded caption has
        // to travel below Recent's rows instead of sitting above them. The two
        // sections swap places in that case, which keeps every folded caption
        // on the bottom edge of the rail.
        let agents_folded = self.sidebar_agents_collapsed;
        let recent_folded = self.sidebar_recent_collapsed;
        let gap_before_agents = agents_folded && recent_folded;
        let gap_before_recent = recent_folded && !agents_folded;
        let swap_sections = agents_folded && !recent_folded;

        let container: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
        // Read while there is still a `cx` to read it from: the drag handler
        // below only ever sees a `Window`, and the cap it clamps against has to
        // be the same one the layout applies or the sidebar springs back from
        // wherever it was dropped.
        let others_floor = self.right_panel_floor(window, cx) + self.document_floor(cx);
        let backing = canvas(
            {
                let container = container.clone();
                move |bounds, _window, _cx| container.set(Some(bounds))
            },
            {
                let container = container.clone();
                let width_cell = self.sidebar_width.clone();
                let dragging = self.sidebar_dragging.clone();
                move |_bounds, _state, window, _cx| {
                    window.on_mouse_event({
                        let container = container.clone();
                        let width_cell = width_cell.clone();
                        let dragging = dragging.clone();
                        move |ev: &MouseMoveEvent, _phase, window, _cx| {
                            if !dragging.get() {
                                return;
                            }
                            let Some(b) = container.get() else {
                                return;
                            };
                            let raw = (ev.position.x - b.origin.x).as_f32();
                            let max = crate::ui::app::side_panel_max(
                                window.viewport_size().width.as_f32(),
                                MIN_SIDEBAR_WIDTH,
                                others_floor,
                            );
                            width_cell.set(raw.clamp(MIN_SIDEBAR_WIDTH, max));
                            window.refresh();
                        }
                    });
                    window.on_mouse_event({
                        let width_cell = width_cell.clone();
                        let dragging = dragging.clone();
                        move |_ev: &MouseUpEvent, _phase, window, cx| {
                            if !dragging.get() {
                                return;
                            }
                            dragging.set(false);
                            let w = width_cell.get();
                            let cfg = cx.global_mut::<Config>();
                            if cfg.sidebar_width != w {
                                cfg.sidebar_width = w;
                                cfg.save();
                            }
                            window.refresh();
                        }
                    });
                }
            },
        )
        .absolute()
        .size_full();

        let handle_active = self.sidebar_dragging.get();
        let handle = div()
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
            .child(
                div()
                    .w(px(1.))
                    .h_full()
                    .when(handle_active, |d| d.bg(cx.theme().drag_border))
                    .group_hover("sidebar-resize", |s| s.bg(cx.theme().drag_border)),
            )
            .on_mouse_down(MouseButton::Left, {
                let dragging = self.sidebar_dragging.clone();
                move |_ev, window, _cx| {
                    dragging.set(true);
                    window.refresh();
                }
            });

        // The fold, when there is one: the column's width runs to nought
        // (or out of it) over the house transition while the content inside
        // keeps its full width — `overflow_hidden` clips it rather than
        // letting every row re-unwrap mid-motion — and the whole column
        // fades with the same curve. The resize handle sits out past the
        // edge and is left out while folding, so the clip cannot eat it.
        let motion = self.sidebar_motion;
        let col = div()
            .relative()
            .flex_shrink_0()
            .h_full()
            .bg(crate::ui::theme::workspace_surface_color(cx))
            .border_r_1()
            .border_color(cx.theme().sidebar_border)
            .child(backing)
            .child(
                // Real pixels, not `size_full`: the rail's own width is a
                // definite `px`, but a percentage off it is still a percentage,
                // and on the passes that size this column from its content it
                // resolves against nothing. Everything below asks for `w_full`
                // — the tab rows, their group blocks, the scroll area — so one
                // unresolved link here collapsed the whole chain and every row
                // fell back to hugging the longest tab name. Border-box takes
                // the rail's 1px right border off the content width.
                v_flex()
                    .w(px(width - 1.))
                    .h_full()
                    .font_family(sidebar_family.clone())
                    .line_height(gpui::relative(1.25))
                    .text_size(px(
                        crate::core::config::SIDEBAR_FONT_SIZE_DEFAULT * sidebar_scale
                    ))
                    .child(crate::ui::app::title_bar_drag(
                        controls.id("sidebar-titlebar-drag"),
                        "sidebar-titlebar-drag",
                        window,
                        cx,
                    ))
                    .child(workspace_head)
                    .child({
                        // The sections column carries its own coordinate
                        // frame for the dissolve band that ends it
                        // (BOTTOM_FADE): the band overlays the sections as
                        // the column's last child, and the model bar — a
                        // later sibling — still paints above it.
                        let surface = crate::ui::theme::workspace_surface_color(cx);
                        let col = v_flex()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(tabs_area);
                        let col = if swap_sections {
                            col.child(recent_area).child(agents_area)
                        } else {
                            col.when(gap_before_agents, |col| col.child(div().flex_1()))
                                .child(agents_area)
                                .when(gap_before_recent, |col| col.child(div().flex_1()))
                                .child(recent_area)
                        };
                        col.child(
                            div()
                                .id("sidebar-bottom-fade")
                                .when(cfg!(test), |fade| {
                                    fade.debug_selector(move || "sidebar-bottom-fade".to_string())
                                })
                                .absolute()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .h(px(BOTTOM_FADE))
                                // A plain ramp of the rail's own ink:
                                // `opacity` scales whatever alpha the
                                // surface carries, so a translucent window
                                // theme dissolves into its own
                                // translucency rather than into a solid
                                // band.
                                .bg(linear_gradient(
                                    180.,
                                    linear_color_stop(surface.opacity(0.), 0.),
                                    linear_color_stop(surface, 1.),
                                )),
                        )
                        .into_any_element()
                    })
                    .child(self.model_bar(sidebar_family, sidebar_scale, cx)),
            )
            .children(motion.is_none().then_some(handle));
        match motion {
            Some(motion) => {
                let closing = motion.closing;
                col.overflow_hidden()
                    .with_animation(
                        ("sidebar-panel-fold", motion.generation as usize),
                        Animation::new(std::time::Duration::from_millis(
                            crate::ui::tab_strip::TRANSITION_MS,
                        ))
                        .with_easing(ease_out_quint()),
                        move |col, delta| {
                            let reach = if closing { 1. - delta } else { delta };
                            col.opacity(reach).w(px(width * reach))
                        },
                    )
                    .into_any_element()
            }
            None => col.w(px(width)).into_any_element(),
        }
    }

    pub(crate) fn sidebar_group_keys(&self, cx: &gpui::App) -> Vec<Option<PathBuf>> {
        let grouping = cx.global::<Config>().sidebar_grouping;
        self.tabs
            .iter()
            .map(|tab| {
                if grouping == SidebarGrouping::None {
                    return None;
                }
                let previous = match tab.sidebar_group.borrow().as_ref() {
                    Some(GroupKey::Repo(path)) => Some(path.clone()),
                    _ => None,
                };
                let cwd = tab.pane.first_leaf().and_then(|leaf| {
                    let view = leaf.terminal()?.read(cx);
                    Some((view.host_id(), view.git_status_cwd()?.to_path_buf()))
                });
                if let Some((id, cwd)) = cwd {
                    let known = cx.global::<GitStatusCache>().known_repo_for(id, &cwd);
                    if let Some(group) = resolved_group(grouping, known, &cwd) {
                        *tab.sidebar_group.borrow_mut() = group.clone().map(GroupKey::Repo);
                        return group;
                    }
                }
                previous
            })
            .collect()
    }

    pub(crate) fn visual_tab_order(&self, cx: &gpui::App) -> Vec<usize> {
        if cx.global::<Config>().tab_bar_position != crate::core::config::TabBarPosition::Left {
            return (0..self.tabs.len()).collect();
        }
        let keys = self.sidebar_group_keys(cx);
        // A folded group's sessions are not on screen, so ⌘N does not count
        // them: the chord addresses the rows the sidebar is actually laying
        // out. Reaching a folded session goes through the header (or any
        // activator, which unfolds its group on arrival).
        sidebar_sections(&keys)
            .into_iter()
            .flat_map(|s| s.tabs)
            .filter(|&i| {
                !cx.global::<Config>()
                    .sidebar_collapsed_groups
                    .contains(&collapse_key(&keys[i]))
            })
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

    /// Which group a tab about to be spawned in `cwd` belongs to, when the
    /// repo probe for that directory has already landed. A bare `None` means
    /// the cache never looked; `Some` is the group [`resolved_group`] reached
    /// — the repo home, the cwd itself under repo-or-directory grouping, or
    /// `Some(None)` for Scratch.
    ///
    /// A tab's group otherwise starts empty and only fills in once its shell
    /// has started and reported a cwd, which parks every new tab in the
    /// scratch group at the bottom of the sidebar until then. A tab spawned
    /// from one already sitting in a repo inherits a warm cache, so seeding
    /// it here lands the tab in its group on the first frame.
    pub(crate) fn spawn_group(
        &self,
        cwd: Option<&Path>,
        cx: &gpui::App,
    ) -> Option<Option<GroupKey>> {
        let cwd = cwd?;
        let host = self
            .window_workspace(cx)
            .as_ref()
            .map_or(crate::ui::host_ops::HostId::LOCAL, |ws| ws.target.host_id());
        let known = cx.try_global::<GitStatusCache>()?.known_repo_for(host, cwd);
        resolved_group(cx.global::<Config>().sidebar_grouping, known, cwd)
            .map(|group| group.map(GroupKey::Repo))
    }
}

/// Whether the Info panel's `+N −M` counts are a button, and what they open
/// if they are. The sidebar row shows the branch alone (the demo's chip);
/// its counts live in the row's hover card, which is not a click target.
pub(crate) fn diff_click_cwd<T>(cfg: &Config, target: Option<T>) -> Option<T> {
    cfg.sidebar_diff_preview.then_some(target).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::hints::tab_badge_label;
    use crate::ui::sidebar_rules::{
        GroupBadge, apply_repo_labels, compact_time_ago, group_badge, group_names, regrouped_order,
        reordered_rows,
    };

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn activity_phase_runs_only_for_visible_working_badges() {
        use crate::core::cli_agent::AgentStatus;
        let needed = |open, statuses: &[AgentStatus]| {
            sidebar_activity_needed(
                open,
                statuses.iter().copied().map(|status| (true, Some(status))),
            )
        };
        // Working badges also appear on the top strip; waiting hints are static.
        assert!(needed(false, &[AgentStatus::Working]));
        assert!(needed(true, &[AgentStatus::Working]));
        assert!(!needed(true, &[AgentStatus::Waiting]));
        assert!(!needed(false, &[AgentStatus::Waiting]));
        assert!(!needed(true, &[AgentStatus::Idle, AgentStatus::Done]));
        assert!(!needed(true, &[AgentStatus::Error]));
        assert!(!needed(false, &[]));
        for status in [AgentStatus::Working, AgentStatus::Waiting] {
            assert!(!sidebar_activity_needed(
                true,
                [(false, Some(status))].into_iter(),
            ));
        }
    }

    #[test]
    fn read_waiting_and_counted_working_do_not_drive_the_phase() {
        use crate::core::cli_agent::AgentStatus::{Done, Waiting, Working};
        assert_eq!(sidebar_phase_status(true, None, 0, Some(Waiting)), None);
        assert_eq!(
            sidebar_phase_status(true, Some(Waiting), 1, Some(Working)),
            None
        );
        assert_eq!(
            sidebar_phase_status(false, Some(Waiting), 1, Some(Working)),
            None
        );
        assert_eq!(
            sidebar_phase_status(true, Some(Done), 1, Some(Working)),
            None
        );
        assert_eq!(
            sidebar_phase_status(false, None, 0, Some(Working)),
            Some(Working)
        );
    }

    #[test]
    fn group_badge_counts_tabs_in_the_highest_priority_category() {
        use crate::core::cli_agent::AgentStatus::{Done, Error, Idle, Waiting, Working};
        let badge =
            |ss: &[Option<crate::core::cli_agent::AgentStatus>]| group_badge(ss.iter().copied());
        // Nothing unseen — whatever the live states — draws nothing.
        assert_eq!(badge(&[]), None);
        assert_eq!(badge(&[None, Some(Idle), Some(Working)]), None);
        // Only tabs in the leading attention category contribute to the count.
        assert_eq!(
            badge(&[Some(Waiting), Some(Waiting), Some(Done)]),
            Some(GroupBadge {
                status: Waiting,
                count: 2
            })
        );
        assert_eq!(
            badge(&[Some(Error), Some(Done)]),
            Some(GroupBadge {
                status: Done,
                count: 1
            })
        );
        // Ask leads even when failures outnumber it.
        assert_eq!(
            badge(&[Some(Error), Some(Error), Some(Waiting)]),
            Some(GroupBadge {
                status: Waiting,
                count: 1
            })
        );
    }

    #[test]
    fn compact_time_ago_ladder_is_coarse_and_monotone() {
        let now = 100_000_000u64;
        assert_eq!(compact_time_ago(now, now), "now");
        assert_eq!(compact_time_ago(now, now - 30), "now");
        // A stamp of zero means "never recorded", not "the epoch".
        assert_eq!(compact_time_ago(now, 0), "now");
        assert_eq!(compact_time_ago(now, now - 5 * 60), "5m");
        assert_eq!(compact_time_ago(now, now - 3 * 3_600), "3h");
        assert_eq!(compact_time_ago(now, now - 2 * 86_400), "2d");
        assert_eq!(compact_time_ago(now, now - 10 * 86_400), "1w");
        assert_eq!(compact_time_ago(now, now - 45 * 86_400), "1mo");
        // Every rung is at least as coarse as the one above it.
        let stamps = [
            now - 5 * 60,
            now - 5 * 3_600,
            now - 5 * 86_400,
            now - 5 * 7 * 86_400,
            now - 5 * 30 * 86_400,
        ];
        for pair in stamps.windows(2) {
            assert!(
                pair[0] >= pair[1],
                "newer stamps must not read as older ones"
            );
        }
    }

    #[test]
    fn diff_preview_setting_gates_the_click_target() {
        let mut cfg = Config::default();
        assert!(cfg.sidebar_diff_preview, "default is today's behaviour");
        assert_eq!(
            diff_click_cwd(&cfg, Some(p("/w/repo"))),
            Some(p("/w/repo")),
            "enabled: the counts are a click target"
        );

        cfg.sidebar_diff_preview = false;
        assert_eq!(
            diff_click_cwd(&cfg, Some(p("/w/repo"))),
            None,
            "disabled: no cwd, so no cursor and no toggle_diff_overlay"
        );
    }

    #[test]
    fn diff_click_target_needs_a_repo_either_way() {
        let mut cfg = Config::default();
        assert_eq!(diff_click_cwd::<PathBuf>(&cfg, None), None);
        cfg.sidebar_diff_preview = false;
        assert_eq!(diff_click_cwd::<PathBuf>(&cfg, None), None);
    }

    #[test]
    fn a_probed_non_repo_groups_by_folder_only_in_the_fallback_mode() {
        let cwd = p("/w/plain");
        assert_eq!(
            resolved_group(SidebarGrouping::RepoOrDirectory, Some(None), &cwd),
            Some(Some(p("/w/plain")))
        );
        assert_eq!(
            resolved_group(SidebarGrouping::Repo, Some(None), &cwd),
            Some(None),
            "under Repo a probed non-repo still falls to Scratch"
        );
        // Never probed: no decision in either mode, so the tab keeps the
        // group it already has instead of bouncing through Scratch.
        assert_eq!(resolved_group(SidebarGrouping::Repo, None, &cwd), None);
        assert_eq!(
            resolved_group(SidebarGrouping::RepoOrDirectory, None, &cwd),
            None
        );
    }

    #[test]
    fn a_known_repo_home_wins_over_the_folder_in_both_modes() {
        for mode in [SidebarGrouping::Repo, SidebarGrouping::RepoOrDirectory] {
            assert_eq!(
                resolved_group(mode, Some(Some(p("/w/repo"))), &p("/w/repo/sub")),
                Some(Some(p("/w/repo")))
            );
        }
    }

    #[test]
    fn sections_order_groups_by_first_appearance_scratch_last() {
        let keys = vec![
            Some(p("/w/beta")),
            None,
            Some(p("/w/alpha")),
            Some(p("/w/beta")),
        ];
        let sections = sidebar_sections(&keys);
        let shape: Vec<(Option<PathBuf>, Option<String>, Vec<usize>)> = sections
            .into_iter()
            .map(|s| (s.key, s.name, s.tabs))
            .collect();
        assert_eq!(
            shape,
            vec![
                (Some(p("/w/beta")), Some("beta".into()), vec![0, 3]),
                (Some(p("/w/alpha")), Some("alpha".into()), vec![2]),
                (None, Some("Scratch".into()), vec![1]),
            ]
        );

        let flat = sidebar_sections(&[None, None]);
        assert_eq!(flat.len(), 1);
        assert_eq!(flat[0].name, None);
        assert_eq!(flat[0].tabs, vec![0, 1]);
    }

    /// The badge on a row and the tab ⌘N opens are two readings of one order,
    /// taken in two places. Grouping makes them diverge from `self.tabs`
    /// order — tab 3 sits in the second row here — so if they are ever read
    /// off different things, the badge names a chord that opens another tab.
    #[test]
    fn a_row_badge_names_the_chord_that_opens_that_row() {
        let keys = vec![
            Some(p("/w/beta")),
            None,
            Some(p("/w/alpha")),
            Some(p("/w/beta")),
        ];
        // What `visual_tab_order` returns for a left tab bar.
        let order: Vec<usize> = sidebar_sections(&keys)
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
            Some(p("/w/alpha")),
            Some(p("/w/beta")),
            Some(p("/w/alpha")),
            None,
        ];
        let alpha = Some(p("/w/alpha"));
        assert_eq!(
            reordered_rows(&keys, &alpha, &[0, 2], 0, 1),
            Some(vec![2, 0, 1, 3])
        );
        assert_eq!(
            reordered_rows(&keys, &alpha, &[0, 2], 1, 0),
            Some(vec![2, 0, 1, 3])
        );
        assert_eq!(reordered_rows(&keys, &alpha, &[0, 2], 1, 1), None);
    }

    #[test]
    fn reordered_rows_leaves_filtered_out_rows_alone() {
        let keys = vec![Some(p("/w/a")), Some(p("/w/a")), Some(p("/w/a"))];
        let a = Some(p("/w/a"));
        assert_eq!(
            reordered_rows(&keys, &a, &[0, 2], 0, 1),
            Some(vec![1, 2, 0])
        );
    }

    #[test]
    fn regrouped_order_moves_the_group_into_the_target_slot() {
        let keys = vec![
            Some(p("/w/alpha")),
            None,
            Some(p("/w/beta")),
            Some(p("/w/alpha")),
            Some(p("/w/gamma")),
        ];
        assert_eq!(
            regrouped_order(&keys, &p("/w/gamma"), &p("/w/alpha")),
            Some(vec![4, 0, 3, 2, 1])
        );
        assert_eq!(
            regrouped_order(&keys, &p("/w/alpha"), &p("/w/gamma")),
            Some(vec![2, 4, 0, 3, 1])
        );
    }

    #[test]
    fn regrouped_order_ignores_self_and_unknown_roots() {
        let keys = vec![Some(p("/w/alpha")), Some(p("/w/beta"))];
        assert_eq!(regrouped_order(&keys, &p("/w/alpha"), &p("/w/alpha")), None);
        assert_eq!(regrouped_order(&keys, &p("/w/gone"), &p("/w/beta")), None);
        assert_eq!(regrouped_order(&keys, &p("/w/alpha"), &p("/w/gone")), None);
    }

    #[test]
    fn group_names_disambiguate_only_the_collisions() {
        let (a, b, c) = (
            p("/home/u/work/app"),
            p("/home/u/fork/app"),
            p("/home/u/tty7"),
        );
        let names = group_names(&[&a, &b, &c]);
        assert_eq!(names, vec!["work/app", "fork/app", "tty7"]);
    }

    #[test]
    fn group_names_handle_suffix_roots() {
        let (short, long) = (p("/app"), p("/x/app"));
        let names = group_names(&[&short, &long]);
        assert_eq!(names, vec!["app", "x/app"]);
    }

    #[test]
    fn repo_labels_replace_only_their_own_groups() {
        let (a, b) = (p("/home/u/work/app"), p("/home/u/fork/app"));
        let mut sections = sidebar_sections(&[Some(a.clone()), Some(b.clone())]);
        // Derived first: the collision is parent-disambiguated.
        assert_eq!(
            sections
                .iter()
                .map(|s| s.name.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("work/app"), Some("fork/app")]
        );
        let mut labels = std::collections::HashMap::new();
        labels.insert("/home/u/work/app".to_string(), "主项目".to_string());
        // An empty label is a hand-edit footgun, not a rename: skipped.
        labels.insert("/home/u/fork/app".to_string(), String::new());
        apply_repo_labels(&mut sections, &labels);
        assert_eq!(
            sections
                .iter()
                .map(|s| s.name.as_deref())
                .collect::<Vec<_>>(),
            vec![Some("主项目"), Some("fork/app")]
        );
    }
}

#[cfg(test)]
mod fold_gpui_tests {
    use gpui::{BorrowAppContext as _, TestAppContext};

    use super::Tty7App;
    // The inline editors below are built through the sidebar's own styling
    // helper, which this module has to name.
    use super::sidebar_inline_input;
    use crate::terminal::git_status::{GitStatusCache, RepoSnapshot};
    use crate::ui::app::test_window::harness_with_tabs;
    use crate::ui::host_ops::HostId;
    use std::path::Path;

    fn plant_repo(app: &Tty7App, index: usize, root: &Path, cx: &mut gpui::App) {
        let leaf = app.tabs[index]
            .pane
            .first_leaf()
            .expect("test tab has a pane");
        leaf.terminal()
            .expect("test pane is a terminal")
            .update(cx, |view, _| {
                view.set_git_status_cwd_for_test(Some(root.to_path_buf()));
            });
        cx.update_global::<GitStatusCache, _>(|cache, _| {
            cache.finish_probe(
                HostId::LOCAL,
                root,
                Some(RepoSnapshot {
                    root: root.to_path_buf(),
                    home: root.to_path_buf(),
                    branch: "main".into(),
                    counts: Some((0, 0)),
                }),
            );
        });
    }

    #[gpui::test]
    fn running_viewer_requests_shared_phase_on_idle_host(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, _, cx| {
            let idle_needed = app.activity_phase_needed(cx);
            app.open_subagent_view(
                crate::ui::subagent_view::SubagentFeed {
                    running: true,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(
                app.activity_phase_needed(cx),
                crate::ui::tab_strip::badge_motion_enabled()
            );
            app.tabs[0].subagent_view.as_mut().unwrap().feed.running = false;
            assert_eq!(app.activity_phase_needed(cx), idle_needed);
        });
    }

    #[gpui::test]
    fn folding_hides_rows_and_expansion_consumes_only_auto_attention(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let root = std::env::temp_dir().join("tty7-sidebar-fold-test");
        let leaves = app.update_in(&mut vcx, |app, _window, cx| {
            for index in 0..2 {
                plant_repo(app, index, &root, cx);
            }
            assert_eq!(app.sidebar_group_keys(cx), vec![Some(root.clone()); 2]);
            let leaves: Vec<_> = app
                .tabs
                .iter()
                .map(|tab| tab.pane.first_leaf().unwrap().terminal().unwrap().clone())
                .collect();
            for leaf in &leaves {
                leaf.update(cx, |view, _| view.mark_agent_auto_unread_for_test());
            }
            leaves[1].update(cx, |view, cx| view.mark_agent_result_unread(false, cx));
            cx.notify();
            leaves
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _window, cx| {
            assert!(
                app.sidebar_slots
                    .borrow()
                    .iter()
                    .all(|slot| slot.size.height > gpui::px(0.))
            );
            app.toggle_sidebar_group(Some(root.clone()), cx);
            assert!(
                cx.global::<crate::core::config::Config>()
                    .sidebar_collapsed_groups
                    .contains(&root.to_string_lossy().to_string())
            );
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _window, cx| {
            assert!(
                app.sidebar_slots
                    .borrow()
                    .iter()
                    .all(|slot| slot.size.height == gpui::px(0.))
            );
            app.toggle_sidebar_group(Some(root.clone()), cx);
            assert!(!leaves[0].read(cx).agent_result_unread());
            assert!(leaves[1].read(cx).agent_result_unread());
        });
        vcx.run_until_parked();
    }

    #[gpui::test]
    fn closing_a_repo_rechecks_membership_after_confirmation(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let a = std::env::temp_dir().join("tty7-sidebar-close-a");
        let b = std::env::temp_dir().join("tty7-sidebar-close-b");
        let remaining = app.update_in(&mut vcx, |app, _window, cx| {
            plant_repo(app, 0, &a, cx);
            plant_repo(app, 1, &a, cx);
            let remaining = app.tabs[1].tree_id.get();
            app.ask_before_closing_group(Some(a.clone()), &[0, 1], cx);
            assert_eq!(app.tabs.len(), 2);
            remaining
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, window, cx| {
            assert!(app.sidebar_group_close_confirm.is_some());
            plant_repo(app, 1, &b, cx);
            app.confirm_sidebar_group_close(Some(&a), window, cx);
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[0].tree_id.get(), remaining);
        });
    }

    fn report_close_state(
        app: &gpui::Entity<Tty7App>,
        index: usize,
        message: crate::daemon::protocol::DaemonMsg,
        stream: &mut crate::daemon::transport::Stream,
        vcx: &mut gpui::VisualTestContext,
        ready: impl Fn(&crate::terminal::view::TerminalView) -> bool,
    ) {
        use std::io::Write as _;

        message.encode(stream).unwrap();
        stream.flush().unwrap();
        for _ in 0..200 {
            if app.read_with(vcx, |app, cx| {
                let leaf = app.tabs[index].pane.first_leaf().unwrap();
                ready(leaf.terminal().unwrap().read(cx))
            }) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("the close state never reached the pane");
    }

    #[gpui::test]
    fn clicking_waiting_tab_reads_attention_without_changing_its_live_state(
        cx: &mut TestAppContext,
    ) {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        use crate::core::config::{Config, TabBarPosition};
        use crate::daemon::protocol::DaemonMsg;
        use gpui::Modifiers;

        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, _window, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
            cx.notify();
            assert_eq!(app.active, 0);
        });
        report_close_state(
            &app,
            1,
            DaemonMsg::Agent(Some(CLIAgent::Pi)),
            &mut streams[1],
            &mut vcx,
            |view| view.agent() == Some(CLIAgent::Pi),
        );
        report_close_state(
            &app,
            1,
            DaemonMsg::AgentStatus(Some(AgentSessionState {
                status: AgentStatus::Waiting,
                message: Some("Choose an option".into()),
                session_id: Some("sidebar-waiting-test".into()),
                launch_argv: None,
                rich: true,
                cwd: None,
                activity: 0,
                model: None,
                provider: None,
                thinking_level: None,
                turns: 0,
                since_ms: None,
            })),
            &mut streams[1],
            &mut vcx,
            |view| {
                view.agent_session()
                    .is_some_and(|s| s.status == AgentStatus::Waiting)
            },
        );
        app.update_in(&mut vcx, |app, _window, cx| {
            let leaf = app.tabs[1]
                .pane
                .first_leaf()
                .unwrap()
                .terminal()
                .unwrap()
                .clone();
            leaf.update(cx, |view, _| view.mark_agent_auto_unread_for_test());
            assert_eq!(app.tabs[1].agent_attention_count(cx), 1);
            cx.notify();
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-waiting-1").is_some());
        let count = vcx.debug_bounds("sidebar-count-1").expect("unread count");
        assert_eq!(count.size.width, gpui::px(11.));
        assert_eq!(count.size.height, gpui::px(11.));
        let row = vcx.debug_bounds("sidebar-row-1").expect("waiting tab");
        let tail = vcx.debug_bounds("sidebar-tail-1").expect("waiting tail");
        assert_eq!(tail.size.width, gpui::px(8.));
        assert_eq!(tail.size.height, gpui::px(8.));
        // Row padding (8), trailing margin (4), then half the 8px slot.
        assert_eq!(
            tail.center(),
            gpui::point(row.right() - gpui::px(8. + 4. + 4.), row.center().y)
        );
        assert_eq!(count.center(), tail.center());
        vcx.simulate_click(row.center(), Modifiers::none());
        vcx.run_until_parked();
        app.read_with(&vcx, |app, cx| {
            assert_eq!(app.active, 1);
            assert_eq!(app.tabs[1].agent_attention_count(cx), 0);
            assert_eq!(app.tabs[1].agent_attention_unread_status(cx), None);
            assert_eq!(app.tabs[1].agent_status(cx), Some(AgentStatus::Waiting));
        });
        assert!(vcx.debug_bounds("sidebar-count-1").is_none());
        assert!(vcx.debug_bounds("sidebar-waiting-1").is_none());
        let dot = vcx
            .debug_bounds("sidebar-dot-1")
            .expect("ordinary waiting dot");
        // A read mark is a plain dot one step over the 8px anchor it centers
        // in — the ladder's lower rung against the 11px unread disc.
        assert_eq!(dot.size.width, gpui::px(9.));
        assert_eq!(dot.size.height, gpui::px(9.));
        let tail_after_read = vcx.debug_bounds("sidebar-tail-1").expect("read tail");
        assert_eq!(tail_after_read, tail);
        assert_eq!(dot.center(), tail_after_read.center());
        app.update_in(&mut vcx, |app, window, cx| {
            app.activate(0, window, cx);
            app.activate(1, window, cx);
            assert_eq!(app.tabs[1].agent_attention_count(cx), 0);
            // New attention, including on the already selected tab, can be
            // acknowledged by another click without changing Waiting.
            let leaf = app.tabs[1]
                .pane
                .first_leaf()
                .unwrap()
                .terminal()
                .unwrap()
                .clone();
            leaf.update(cx, |view, _| view.mark_agent_auto_unread_for_test());
            cx.notify();
        });
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-waiting-1").is_some());
        let row = vcx.debug_bounds("sidebar-row-1").unwrap();
        vcx.simulate_click(row.center(), Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-count-1").is_none());
        assert!(vcx.debug_bounds("sidebar-waiting-1").is_none());
        assert!(vcx.debug_bounds("sidebar-dot-1").is_some());
    }

    #[gpui::test]
    fn idle_dot_shares_the_tail_anchor_and_tail_click_does_not_activate_the_row(
        cx: &mut TestAppContext,
    ) {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        use crate::core::config::{Config, TabBarPosition};
        use crate::daemon::protocol::DaemonMsg;
        use gpui::{Modifiers, point, px, size};

        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        let target = app.update_in(&mut vcx, |app, _window, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
            cx.notify();
            app.tabs[1].tree_id.get()
        });
        report_close_state(
            &app,
            1,
            DaemonMsg::Agent(Some(CLIAgent::Pi)),
            &mut streams[1],
            &mut vcx,
            |view| view.agent() == Some(CLIAgent::Pi),
        );
        report_close_state(
            &app,
            1,
            DaemonMsg::AgentStatus(Some(AgentSessionState {
                status: AgentStatus::Idle,
                message: None,
                session_id: Some("sidebar-idle-tail-test".into()),
                launch_argv: None,
                rich: true,
                cwd: None,
                activity: 0,
                model: None,
                provider: None,
                thinking_level: None,
                turns: 0,
                since_ms: None,
            })),
            &mut streams[1],
            &mut vcx,
            |view| {
                view.agent_session()
                    .is_some_and(|s| s.status == AgentStatus::Idle)
            },
        );
        // The idle ring rides the same 8px anchor in both selected and
        // unselected rows; switching rows must not move it.
        for active in [0, 1, 0] {
            app.update_in(&mut vcx, |app, window, cx| {
                app.activate(active, window, cx);
                cx.notify();
            });
            vcx.run_until_parked();
            let row = vcx.debug_bounds("sidebar-row-1").expect("idle row");
            let tail = vcx.debug_bounds("sidebar-tail-1").expect("idle tail");
            let dot = vcx.debug_bounds("sidebar-dot-1").expect("idle dot");
            let close_icon = vcx
                .debug_bounds("sidebar-close-icon-1")
                .expect("close icon");
            assert_eq!(close_icon.size.width, px(8.));
            assert_eq!(close_icon.size.height, px(8.));
            assert_eq!(close_icon.center(), tail.center());
            assert_eq!(tail.size.width, px(8.));
            assert_eq!(tail.size.height, px(8.));
            assert_eq!(dot.size, size(px(9.), px(9.)));
            assert_eq!(dot.center(), tail.center());
            assert_eq!(
                tail.center(),
                point(row.right() - px(8. + 4. + 4.), row.center().y)
            );
            assert!(vcx.debug_bounds("sidebar-count-1").is_none());
        }

        let row = vcx.debug_bounds("sidebar-row-1").unwrap();
        let tail = vcx.debug_bounds("sidebar-tail-1").unwrap();
        // Exercise row hover, target hover, and leaving the target through
        // GPUI's event dispatcher. Bounds alone do not establish opacity.
        for position in [row.center(), tail.center(), row.center()] {
            vcx.simulate_mouse_move(position, None, Modifiers::none());
            vcx.run_until_parked();
            assert_eq!(vcx.debug_bounds("sidebar-tail-1"), Some(tail));
            assert_eq!(
                vcx.debug_bounds("sidebar-dot-1").unwrap().center(),
                tail.center()
            );
            app.read_with(&vcx, |app, cx| {
                assert_eq!(app.active, 0);
                assert_eq!(app.tabs.len(), 2);
                assert!(app.sidebar_close_confirm.is_none());
                assert_eq!(app.tabs[1].agent_status(cx), Some(AgentStatus::Idle));
            });
        }
        vcx.simulate_mouse_move(tail.center(), None, Modifiers::none());
        vcx.run_until_parked();
        vcx.simulate_click(tail.center(), Modifiers::none());
        vcx.run_until_parked();
        app.read_with(&vcx, |app, cx| {
            assert_eq!(
                app.active, 0,
                "tail click must not bubble to row activation"
            );
            assert_eq!(app.tabs.len(), 2, "close must still await confirmation");
            assert_eq!(app.sidebar_close_confirm.as_ref().unwrap().tab, target);
            assert_eq!(app.tabs[1].agent_status(cx), Some(AgentStatus::Idle));
        });
        app.update_in(&mut vcx, |app, _window, cx| {
            app.cancel_sidebar_tab_close(target, cx);
        });
        vcx.run_until_parked();
        assert_eq!(vcx.debug_bounds("sidebar-tail-1"), Some(tail));
        assert_eq!(
            vcx.debug_bounds("sidebar-dot-1").unwrap().center(),
            tail.center()
        );
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.active, 0);
            assert_eq!(app.tabs.len(), 2);
            assert!(app.sidebar_close_confirm.is_none());
        });
    }

    #[gpui::test]
    fn folded_sections_sink_to_the_bottom_of_the_sidebar(cx: &mut TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use gpui::{px, size};

        // Every combination of folded sections must leave each folded caption
        // on the bottom edge of the rail, just above the model bar.
        for (agents_folded, recent_folded) in
            [(true, true), (true, false), (false, true), (false, false)]
        {
            let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
            app.update_in(&mut vcx, |app, _, cx| {
                cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
                app.sidebar_agents_collapsed = agents_folded;
                app.sidebar_recent_collapsed = recent_folded;
                app.sidebar_agents_gen += 1;
                app.sidebar_recent_gen += 1;
                cx.notify();
            });
            vcx.simulate_resize(size(px(1000.), px(600.)));
            vcx.run_until_parked();
            let dock = vcx
                .debug_bounds("model-bar-trigger")
                .expect("model bar trigger");
            let agents = vcx.debug_bounds("sidebar-agents-caption");
            let recent = vcx.debug_bounds("sidebar-recent-caption");
            let context = format!("agents_folded={agents_folded}, recent_folded={recent_folded}");
            if agents_folded {
                let caption = agents.unwrap_or_else(|| panic!("{context}: Agents caption"));
                assert!(
                    caption.bottom() <= dock.top(),
                    "{context}: a folded Agents caption must sit on the rail's bottom edge: {caption:?} / {dock:?}"
                );
            }
            if recent_folded {
                let caption = recent.unwrap_or_else(|| panic!("{context}: Recent caption"));
                assert!(
                    caption.bottom() <= dock.top(),
                    "{context}: a folded Recent caption must sit on the rail's bottom edge: {caption:?} / {dock:?}"
                );
            }
        }
    }

    #[gpui::test]
    fn sidebar_sections_do_not_overlap_when_sessions_overfill(cx: &mut TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use gpui::{px, size};

        let (app, mut vcx, _streams) = harness_with_tabs(cx, 24);
        app.update_in(&mut vcx, |app, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
            app.sidebar_agents = vec![crate::ui::sidebar_agents::AgentTree {
                id: "overlap-repro".into(),
                stage: crate::ui::recent_sessions::EmmaStage::Build,
                title: "Emma test task".into(),
                elapsed: "1m".into(),
                kids: vec![crate::ui::sidebar_agents::SubagentRow {
                    id: "overlap-child".into(),
                    name: "Explorer".into(),
                    title: "Investigating".into(),
                    elapsed: "1m".into(),
                    mark: crate::ui::sidebar_agents::SubagentMark::Running,
                }],
            }];
            cx.notify();
        });
        vcx.simulate_resize(size(px(1000.), px(480.)));
        vcx.run_until_parked();
        let last = vcx
            .debug_bounds("sidebar-row-23")
            .expect("last session row");
        app.read_with(&vcx, |app, _| {
            let sessions = app.sidebar_scroll.bounds();
            let agents = app.sidebar_agents_scroll.bounds();
            let recent = app.sidebar_recent_scroll.bounds();
            assert!(
                agents.top() >= sessions.bottom(),
                "Agents must follow the session viewport: {sessions:?} / {agents:?}"
            );
            assert!(
                recent.top() >= agents.bottom(),
                "Recent must follow Agents: {agents:?} / {recent:?}"
            );
            assert!(
                last.bottom() <= sessions.bottom() || app.sidebar_scroll.max_offset().y > px(0.),
                "overflowing sessions need a scroll range: {last:?} / {sessions:?}"
            );
        });
        let position = app.read_with(&vcx, |app, _| app.sidebar_scroll.bounds().center());
        vcx.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-2000.))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.run_until_parked();
        let last = vcx
            .debug_bounds("sidebar-row-23")
            .expect("last session after scrolling");
        app.read_with(&vcx, |app, _| {
            let viewport = app.sidebar_scroll.bounds();
            assert!(app.sidebar_scroll.offset().y < px(0.));
            assert!(last.top() >= viewport.top() && last.bottom() <= viewport.bottom());
        });
    }

    #[gpui::test]
    fn sidebar_sections_keep_scroll_access_across_sizes(cx: &mut TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use crate::ui::recent_sessions::{EmmaStage, RecentSession};
        use crate::ui::sidebar_agents::{AgentTree, SubagentMark, SubagentRow};
        use gpui::{point, px, size};

        for tab_count in [2, 24] {
            let (app, mut vcx, _streams) = harness_with_tabs(cx, tab_count);
            for font_size in [12., 16., 24.] {
                for height in [360., 600., 900.] {
                    for populated in [false, true] {
                        app.update_in(&mut vcx, |app, _, cx| {
                            let config = cx.global_mut::<Config>();
                            config.tab_bar_position = TabBarPosition::Left;
                            config.sidebar_font_size = font_size;
                            app.sidebar_agents = if populated {
                                vec![AgentTree {
                                    id: "scroll-matrix".into(),
                                    stage: EmmaStage::Build,
                                    title: "Emma task".into(),
                                    elapsed: "1m".into(),
                                    kids: (0..40)
                                        .map(|i| SubagentRow {
                                            id: format!("kid-{i}").into(),
                                            name: "Explorer".into(),
                                            title: format!("Task {i}").into(),
                                            elapsed: "1m".into(),
                                            mark: SubagentMark::Done,
                                        })
                                        .collect(),
                                }]
                            } else {
                                vec![]
                            };
                            app.recent_sessions = if populated {
                                (0..20)
                                    .map(|i| RecentSession {
                                        id: format!("recent-{i}"),
                                        task_dir: format!("20261021000000_{i}"),
                                        title: format!("Recent {i}"),
                                        stage: EmmaStage::Build,
                                        stashed_from: None,
                                        updated_at: 0,
                                        seq: i + 1,
                                        tags: vec![],
                                    })
                                    .collect()
                            } else {
                                vec![]
                            };
                            for scroll in [
                                &app.sidebar_scroll,
                                &app.sidebar_agents_scroll,
                                &app.sidebar_recent_scroll,
                            ] {
                                scroll.set_offset(point(px(0.), px(0.)));
                            }
                            cx.notify();
                        });
                        vcx.simulate_resize(size(px(1000.), px(height)));
                        vcx.run_until_parked();
                        app.update_in(&mut vcx, |app, _, cx| {
                            let sessions = app.sidebar_scroll.bounds();
                            let agents = app.sidebar_agents_scroll.bounds();
                            let recent = app.sidebar_recent_scroll.bounds();
                            let context = format!(
                                "tabs={tab_count}, font={font_size}, height={height}, populated={populated}: {sessions:?}, {agents:?}, {recent:?}"
                            );
                            assert!(agents.top() >= sessions.bottom(), "{context}");
                            assert!(recent.top() >= agents.bottom(), "{context}");
                            assert!(sessions.size.height <= px(height * 0.4), "{context}");
                            assert!(recent.bottom() <= px(height), "{context}");
                            if tab_count == 24 {
                                assert!(app.sidebar_scroll.max_offset().y > px(0.), "{context}");
                            } else if !populated && height >= 600. {
                                assert_eq!(app.sidebar_scroll.max_offset().y, px(0.), "{context}");
                            }
                            assert!(sessions.size.height >= px(34.), "{context}");
                            if populated {
                                for scroll in [&app.sidebar_agents_scroll, &app.sidebar_recent_scroll] {
                                    assert!(scroll.bounds().size.height > px(0.), "{context}");
                                    assert!(scroll.max_offset().y > px(0.), "{context}");
                                }
                            }
                            for scroll in [
                                &app.sidebar_scroll,
                                &app.sidebar_agents_scroll,
                                &app.sidebar_recent_scroll,
                            ] {
                                scroll.scroll_to_bottom();
                            }
                            app.recent_bucket = crate::ui::recent_sessions::RecentBucket::Open;
                            cx.notify();
                        });
                        vcx.run_until_parked();
                        let selector = if tab_count == 24 {
                            "sidebar-row-23"
                        } else {
                            "sidebar-row-1"
                        };
                        let last = vcx.debug_bounds(selector).expect("last session laid out");
                        app.read_with(&vcx, |app, _| {
                            let sessions = app.sidebar_scroll.bounds();
                            assert!(
                                last.bottom() <= sessions.bottom(),
                                "last session accessible: {last:?} / {sessions:?}"
                            );
                            for scroll in [
                                &app.sidebar_scroll,
                                &app.sidebar_agents_scroll,
                                &app.sidebar_recent_scroll,
                            ] {
                                assert_eq!(scroll.offset().y, -scroll.max_offset().y);
                            }
                        });
                    }
                }
            }
        }
    }

    #[gpui::test]
    fn inline_sidebar_editors_keep_pixel_height_across_interface_sizes(cx: &mut TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use gpui::px;

        let (app, mut vcx, _streams) = harness_with_tabs(cx, 1);
        let root = std::env::temp_dir().join("tty7-sidebar-inline-font-layout");
        app.update_in(&mut vcx, |app, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
            plant_repo(app, 0, &root, cx);
            cx.notify();
        });
        for sidebar_size in [12., 16., 24.] {
            for kind in 0..3 {
                let mut heights = Vec::new();
                for ui_size in [12., 24.] {
                    let editor = app.update_in(&mut vcx, |app, window, cx| {
                        app.renaming = None;
                        app.sidebar_group_rename = None;
                        app.workspace_rename = None;
                        cx.global_mut::<Config>().sidebar_font_size = sidebar_size;
                        cx.global_mut::<Config>().ui_font_size = ui_size;
                        match kind {
                            0 => app.start_rename(0, window, cx),
                            1 => app.start_repo_rename(root.clone(), window, cx),
                            _ => app.start_workspace_rename(window, cx),
                        }
                        let editor = match kind {
                            0 => app.renaming.as_ref().unwrap().input.clone(),
                            1 => app.sidebar_group_rename.as_ref().unwrap().input.clone(),
                            _ => app.workspace_rename.as_ref().unwrap().input.clone(),
                        };
                        editor.update(cx, |state, cx| state.set_value("Sidebar 编辑", window, cx));
                        // Inspect the actual Input's style overrides, not only its
                        // enclosing row (which can hide a clipped inner editor).
                        let scale = sidebar_size / 16.;
                        let (font, line, pad) = if kind == 2 {
                            (13. * scale, 18. * scale, 3. * scale)
                        } else {
                            (12.5 * scale, 12.5 * scale * 1.25, 4.)
                        };
                        let mut input = sidebar_inline_input(
                            gpui_component::input::Input::new(&editor),
                            "Arial".into(),
                            font,
                            line,
                            pad,
                        );
                        let style = gpui::Styled::style(&mut input);
                        assert_eq!(
                            style.size.height,
                            Some(px((line + 2. * pad).max(24.)).into())
                        );
                        assert_eq!(style.padding.top, Some(px(pad).into()));
                        assert_eq!(style.padding.bottom, Some(px(pad).into()));
                        assert!((line + 2. * pad).max(24.) - 2. * pad >= line);
                        cx.notify();
                        editor
                    });
                    vcx.run_until_parked();
                    let selector = match kind {
                        0 => "sidebar-rename-0",
                        1 => "sidebar-group-rename-0",
                        _ => "workspace-rename",
                    };
                    let bounds = vcx.debug_bounds(selector).unwrap_or_else(|| {
                        panic!("inline editor {selector} rendered at {sidebar_size}/{ui_size}")
                    });
                    let scale = sidebar_size / 16.;
                    let minimum = if kind == 2 {
                        (24. * scale).max(24.)
                    } else {
                        (12.5 * scale * 1.25 + 8.).max(24.)
                    };
                    assert!(
                        bounds.size.height >= px(minimum),
                        "{selector} {sidebar_size}/{ui_size}: {bounds:?}"
                    );
                    app.read_with(&vcx, |_, cx| {
                        let content = editor
                            .read(cx)
                            .range_to_bounds(&(0..1))
                            .expect("editor text laid out");
                        let line = if kind == 2 {
                            18. * scale
                        } else {
                            12.5 * scale * 1.25
                        };
                        // GPUI rounds TextStyle's line height to logical pixels.
                        assert_eq!(
                            content.size.height,
                            px(line).round(),
                            "editor line {selector} {sidebar_size}/{ui_size}: {content:?}"
                        );
                        assert!(
                            content.top() >= bounds.top() && content.bottom() <= bounds.bottom(),
                            "editor text must fit within {selector}: {content:?} / {bounds:?}"
                        );
                    });
                    heights.push(bounds.size.height);
                }
                assert_eq!(
                    heights[0], heights[1],
                    "kind={kind}, sidebar={sidebar_size}"
                );
            }
        }
    }

    #[gpui::test]
    fn folded_group_count_is_11px_at_the_trailing_anchor(cx: &mut TestAppContext) {
        use crate::core::cli_agent::{AgentSessionState, AgentStatus, CLIAgent};
        use crate::core::config::{Config, TabBarPosition};
        use crate::daemon::protocol::DaemonMsg;
        use gpui::{Modifiers, point, px};

        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        let root = std::env::temp_dir().join("tty7-sidebar-group-count-geometry");
        app.update_in(&mut vcx, |app, _window, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
            for index in 0..2 {
                plant_repo(app, index, &root, cx);
            }
            cx.notify();
        });
        report_close_state(
            &app,
            1,
            DaemonMsg::Agent(Some(CLIAgent::Pi)),
            &mut streams[1],
            &mut vcx,
            |view| view.agent() == Some(CLIAgent::Pi),
        );
        report_close_state(
            &app,
            1,
            DaemonMsg::AgentStatus(Some(AgentSessionState {
                status: AgentStatus::Waiting,
                message: None,
                session_id: Some("sidebar-group-count-test".into()),
                launch_argv: None,
                rich: true,
                cwd: None,
                activity: 0,
                model: None,
                provider: None,
                thinking_level: None,
                turns: 0,
                since_ms: None,
            })),
            &mut streams[1],
            &mut vcx,
            |view| {
                view.agent_session()
                    .is_some_and(|s| s.status == AgentStatus::Waiting)
            },
        );
        app.update_in(&mut vcx, |app, _window, cx| {
            let leaf = app.tabs[1]
                .pane
                .first_leaf()
                .unwrap()
                .terminal()
                .unwrap()
                .clone();
            leaf.update(cx, |view, _| view.mark_agent_auto_unread_for_test());
            assert_eq!(app.tabs[1].agent_attention_count(cx), 1);
            cx.notify();
        });
        vcx.run_until_parked();
        let row_count = vcx
            .debug_bounds("sidebar-count-1")
            .expect("expanded row count");
        assert_eq!(row_count.size.width, px(11.));
        assert_eq!(row_count.size.height, px(11.));
        assert!(vcx.debug_bounds("sidebar-group-count-0").is_none());
        let band = vcx.debug_bounds("sidebar-group-0").expect("expanded group");
        vcx.simulate_click(band.center(), Modifiers::none());
        vcx.run_until_parked();
        let count = vcx
            .debug_bounds("sidebar-group-count-0")
            .expect("folded group count");
        let folded_band = vcx.debug_bounds("sidebar-group-0").unwrap();
        assert_eq!(count.size, row_count.size);
        assert_eq!(
            count.center(),
            point(
                folded_band.right() - px(8. + 4. + 4.),
                folded_band.center().y
            )
        );
        assert!(vcx.debug_bounds("sidebar-row-1").is_none());
        app.read_with(&vcx, |app, cx| {
            assert!(app.sidebar_group_collapsed(&Some(root.clone()), cx));
            assert_eq!(app.tabs[1].agent_attention_count(cx), 1);
            assert_eq!(app.active, 0);
        });
        vcx.simulate_click(folded_band.center(), Modifiers::none());
        vcx.run_until_parked();
        assert!(vcx.debug_bounds("sidebar-group-count-0").is_none());
        assert!(vcx.debug_bounds("sidebar-count-1").is_none());
        assert!(vcx.debug_bounds("sidebar-dot-1").is_some());
        app.read_with(&vcx, |app, cx| {
            assert!(!app.sidebar_group_collapsed(&Some(root.clone()), cx));
            assert_eq!(app.tabs[1].agent_attention_count(cx), 0);
            assert_eq!(app.tabs[1].agent_status(cx), Some(AgentStatus::Waiting));
            assert_eq!(app.active, 0);
        });
    }

    #[gpui::test]
    fn bottom_fade_dissolves_into_the_edge_above_the_model_bar(cx: &mut TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use gpui::px;

        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |_app, _window, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
            cx.notify();
        });
        vcx.run_until_parked();
        let fade = vcx
            .debug_bounds("sidebar-bottom-fade")
            .expect("dissolve band");
        let trigger = vcx
            .debug_bounds("model-bar-trigger")
            .expect("model bar trigger");
        assert_eq!(fade.size.height, px(28.));
        // The band ends exactly where the model bar begins: the bar's own
        // 4px top padding is all that separates the two.
        assert_eq!(fade.bottom(), trigger.top() - px(4.));
    }

    #[gpui::test]
    fn confirming_a_repo_closes_pi_tabs_without_child_confirmation(cx: &mut TestAppContext) {
        use crate::core::cli_agent::CLIAgent;
        use crate::core::config::{Config, TabBarPosition};
        use crate::daemon::protocol::DaemonMsg;

        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 3);
        let root = std::env::temp_dir().join("tty7-sidebar-close-pi");
        let other = std::env::temp_dir().join("tty7-sidebar-close-pi-other");
        let survivor = app.update_in(&mut vcx, |app, _window, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
            plant_repo(app, 0, &root, cx);
            plant_repo(app, 1, &other, cx);
            plant_repo(app, 2, &root, cx);
            app.tabs[1].tree_id.get()
        });
        for index in [0, 2] {
            report_close_state(
                &app,
                index,
                DaemonMsg::Agent(Some(CLIAgent::Pi)),
                &mut streams[index],
                &mut vcx,
                |view| view.agent() == Some(CLIAgent::Pi),
            );
        }
        app.update_in(&mut vcx, |app, window, cx| {
            // These same tabs still require confirmation when closed alone.
            app.close_tab(0, window, cx);
            assert!(app.sidebar_close_confirm.is_some());
            assert_eq!(app.tabs.len(), 3);
            app.ask_before_closing_group(Some(root.clone()), &[0, 2], cx);
            assert!(app.sidebar_close_confirm.is_none());
            app.confirm_sidebar_group_close(Some(&root), window, cx);
            assert!(app.sidebar_group_close_confirm.is_none());
            assert!(app.sidebar_close_confirm.is_none());
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[0].tree_id.get(), survivor);
        });
        vcx.run_until_parked();
        assert!(!vcx.has_pending_prompt());
    }

    #[gpui::test]
    fn clicking_repo_confirmation_does_not_open_a_child_confirmation(cx: &mut TestAppContext) {
        use crate::core::cli_agent::CLIAgent;
        use crate::core::config::{Config, TabBarPosition};
        use crate::daemon::protocol::DaemonMsg;
        use gpui::{Modifiers, point, px};

        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 3);
        let root = std::env::temp_dir().join("tty7-sidebar-click-close-pi");
        let other = std::env::temp_dir().join("tty7-sidebar-click-close-other");
        let survivor = app.update_in(&mut vcx, |app, _window, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
            plant_repo(app, 0, &root, cx);
            plant_repo(app, 1, &root, cx);
            plant_repo(app, 2, &other, cx);
            cx.notify();
            app.tabs[2].tree_id.get()
        });
        for (index, stream) in streams.iter_mut().enumerate() {
            report_close_state(
                &app,
                index,
                DaemonMsg::Agent(Some(CLIAgent::Pi)),
                stream,
                &mut vcx,
                |view| view.agent() == Some(CLIAgent::Pi),
            );
        }
        vcx.run_until_parked();
        let band = vcx
            .debug_bounds("sidebar-group-0")
            .expect("group is rendered");
        vcx.simulate_click(
            point(band.right() - px(12.), band.center().y),
            Modifiers::none(),
        );
        app.read_with(&vcx, |app, _| {
            assert!(app.sidebar_group_close_confirm.is_some());
            assert!(app.sidebar_close_confirm.is_none());
            assert_eq!(app.tabs.len(), 3);
        });
        vcx.run_until_parked();
        let confirm = vcx
            .debug_bounds("sidebar-group-confirm-0")
            .expect("group confirm pair is rendered");
        vcx.simulate_click(
            point(confirm.origin.x + px(12.), confirm.center().y),
            Modifiers::none(),
        );
        vcx.run_until_parked();
        app.read_with(&vcx, |app, _| {
            assert!(app.sidebar_group_close_confirm.is_none());
            assert!(app.sidebar_close_confirm.is_none());
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[0].tree_id.get(), survivor);
        });
        assert!(!vcx.has_pending_prompt());
    }

    #[gpui::test]
    fn confirming_a_repo_closes_warn_ssh_tabs_without_child_confirmation(cx: &mut TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use crate::daemon::protocol::{DaemonMsg, SshPhase};

        let (app, mut vcx, mut streams) = harness_with_tabs(cx, 2);
        let root = std::env::temp_dir().join("tty7-sidebar-close-ssh");
        app.update_in(&mut vcx, |app, _window, cx| {
            let cfg = cx.global_mut::<Config>();
            cfg.tab_bar_position = TabBarPosition::Left;
            cfg.ssh_warn_on_close = true;
            for index in 0..2 {
                plant_repo(app, index, &root, cx);
            }
        });
        for (index, stream) in streams.iter_mut().enumerate() {
            report_close_state(
                &app,
                index,
                DaemonMsg::SshStatus {
                    phase: SshPhase::Connected,
                },
                stream,
                &mut vcx,
                |view| matches!(view.ssh_phase(), Some(SshPhase::Connected)),
            );
        }
        app.update_in(&mut vcx, |app, window, cx| {
            app.close_tab(0, window, cx);
            assert!(app.sidebar_close_confirm.is_some());
            assert_eq!(app.tabs.len(), 2);
            app.cancel_sidebar_tab_close(app.tabs[0].tree_id.get(), cx);
            // Without group approval, bulk close queues SSH confirmation.
            app.close_sidebar_group_tabs(vec![0, 1], false, window, cx);
            assert_eq!(app.tabs.len(), 2);
            assert!(app.sidebar_close_confirm.is_some());
            app.cancel_sidebar_tab_close(app.tabs[0].tree_id.get(), cx);
            app.ask_before_closing_group(Some(root.clone()), &[0, 1], cx);
            app.cancel_sidebar_group_close(Some(&root), cx);
            assert_eq!(app.tabs.len(), 2);
            app.ask_before_closing_group(Some(root.clone()), &[0, 1], cx);
            app.confirm_sidebar_group_close(Some(&root), window, cx);
            assert!(app.sidebar_group_close_confirm.is_none());
            assert!(app.sidebar_close_confirm.is_none());
            assert!(
                app.tabs.is_empty(),
                "group confirmation must cover warn-SSH tabs too"
            );
        });
        vcx.run_until_parked();
        assert!(!vcx.has_pending_prompt());
    }

    #[gpui::test]
    fn cancelling_a_rendered_repo_close_keeps_its_tabs(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let root = std::env::temp_dir().join("tty7-sidebar-close-cancel");
        app.update_in(&mut vcx, |app, _window, cx| {
            plant_repo(app, 0, &root, cx);
            plant_repo(app, 1, &root, cx);
            app.ask_before_closing_group(Some(root.clone()), &[0, 1], cx);
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _window, cx| {
            assert!(app.sidebar_group_close_confirm.is_some());
            app.cancel_sidebar_group_close(Some(&root), cx);
            assert!(app.sidebar_group_close_confirm.is_none());
            assert_eq!(app.tabs.len(), 2);
        });
        vcx.run_until_parked();
    }

    #[gpui::test]
    fn closing_scratch_waits_for_confirmation(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 3);
        let root = std::env::temp_dir().join("tty7-sidebar-scratch-survivor");
        let remaining = app.update_in(&mut vcx, |app, _window, cx| {
            plant_repo(app, 2, &root, cx);
            assert_eq!(app.sidebar_group_keys(cx), vec![None, None, Some(root)]);
            let remaining = app.tabs[2].tree_id.get();
            app.ask_before_closing_group(None, &[0, 1], cx);
            assert_eq!(app.tabs.len(), 3);
            app.cancel_sidebar_group_close(None, cx);
            assert_eq!(app.tabs.len(), 3);
            app.ask_before_closing_group(None, &[0, 1], cx);
            remaining
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, window, cx| {
            app.confirm_sidebar_group_close(None, window, cx);
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[0].tree_id.get(), remaining);
        });
    }

    #[gpui::test]
    fn tab_close_buttons_wait_for_confirmation(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, window, cx| {
            let target = app.tabs[0].tree_id.get();
            let remaining = app.tabs[1].tree_id.get();
            app.ask_before_closing_sidebar_tab(0, cx);
            assert_eq!(app.tabs.len(), 2);
            app.cancel_sidebar_tab_close(target, cx);
            assert_eq!(app.tabs.len(), 2);
            app.ask_before_closing_sidebar_tab(0, cx);
            app.confirm_sidebar_tab_close(target, window, cx);
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[0].tree_id.get(), remaining);
        });
    }

    #[gpui::test]
    fn top_close_uses_tab_identity_after_reorder(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |app, window, cx| {
            let target = app.tabs[1].tree_id.get();
            let remaining = app.tabs[0].tree_id.get();
            app.ask_before_closing_top_tab(1, cx);
            assert_eq!(app.tabs.len(), 2);
            app.tabs.swap(0, 1);
            app.confirm_top_tab_close(target, window, cx);
            assert_eq!(app.tabs.len(), 1);
            assert_eq!(app.tabs[0].tree_id.get(), remaining);
        });
    }

    #[gpui::test]
    fn visiting_tab_consumes_manual_unread_but_group_expansion_does_not(cx: &mut TestAppContext) {
        let (app, mut vcx, _streams) = harness_with_tabs(cx, 2);
        let root = std::env::temp_dir().join("tty7-sidebar-manual-unread");
        let leaf = app.update_in(&mut vcx, |app, _window, cx| {
            plant_repo(app, 0, &root, cx);
            plant_repo(app, 1, &root, cx);
            let leaf = app.tabs[1]
                .pane
                .first_leaf()
                .unwrap()
                .terminal()
                .unwrap()
                .clone();
            leaf.update(cx, |view, cx| view.mark_agent_result_unread(false, cx));
            app.toggle_sidebar_group(Some(root.clone()), cx);
            app.toggle_sidebar_group(Some(root.clone()), cx);
            assert!(leaf.read(cx).agent_result_unread());
            leaf
        });
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, window, cx| {
            app.activate(1, window, cx);
            assert!(!leaf.read(cx).agent_result_unread());
        });
    }
}
