//! Cross-window tab/pane tear-off and external-window re-docking.
//!
//! Three gestures share this module:
//!
//! 1. **Tab tear-off**: dragging a tab from the left sidebar (or top tab strip)
//!    past [`TEAR_OFF_MARGIN`] outside its window detaches that live tab into a
//!    brand new window positioned near the drop point — zero process restarts.
//! 2. **Cross-window tab / pane drop**: dragging a tab row or a terminal
//!    header's drag grip (`pane-grip`) into another open tty7 window on the
//!    same host inserts it as a tab there (at the caret slot if over the
//!    sidebar/strip, or appended and activated), closing the source window if
//!    that was its last tab.
//! 3. **External-window re-docking**: dragging an external tty7 window itself
//!    by its titlebar back over another compatible tty7 window lights up a dock
//!    overlay and, on release, restores its tab(s) into the target window and
//!    closes the external window.

use std::time::Duration;

use gpui::{
    AnyElement, AnyWindowHandle, App, Bounds, Context, Entity, EntityId, Global, Pixels, Point,
    Size, Window, div, point, prelude::*, px, size,
};
use gpui_component::ActiveTheme as _;
use tty7_core::core::machine::TabId;

use crate::core::session::{WorkspaceId, WorkspaceStore};
use crate::ui::app::{TITLE_BAR_HEIGHT, Tty7App};
use crate::ui::i18n::{L10nKey, t};
use crate::ui::windows::{MIN_SIZE, WindowRegistry};

/// How far past a window edge a dragged tab or pane must travel before it
/// detaches into a new window. Prevents accidental tear-off when grazing the
/// left sidebar edge during vertical reordering.
pub(crate) const TEAR_OFF_MARGIN: f32 = 24.;

/// What a cross-window drag is carrying.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DragPayload {
    Tab(TabId),
    Pane(EntityId),
}

/// Resolved destination of an in-flight cross-window tab or pane drag.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum CrossWindowDrop {
    /// Detach into a brand new window near `screen_pos`.
    NewWindow {
        payload: DragPayload,
        screen_pos: Point<Pixels>,
    },
    /// Insert into an existing compatible tty7 window at target-local `pointer`.
    DockInto {
        payload: DragPayload,
        target: WorkspaceId,
        pointer: Point<Pixels>,
    },
}

/// Global dock preview shown by whichever window is currently under an
/// incoming cross-window drag (tab drag, pane drag, or external window move).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CrossWindowDockTarget {
    pub(crate) source: WorkspaceId,
    pub(crate) target: WorkspaceId,
    /// Pointer in `target`'s local logical coordinates.
    pub(crate) pointer: Point<Pixels>,
}

#[derive(Default)]
pub(crate) struct CrossWindowDockPreview {
    current: Option<CrossWindowDockTarget>,
}

impl Global for CrossWindowDockPreview {}

pub(crate) fn set_preview(cx: &mut App, next: Option<CrossWindowDockTarget>) {
    let previous = cx
        .try_global::<CrossWindowDockPreview>()
        .and_then(|p| p.current);
    if previous == next {
        return;
    }
    cx.default_global::<CrossWindowDockPreview>().current = next;
    let mut to_refresh = Vec::with_capacity(2);
    if let Some(prev) = previous {
        to_refresh.push(prev.target);
    }
    if let Some(curr) = next
        && !to_refresh.contains(&curr.target)
    {
        to_refresh.push(curr.target);
    }
    for ws in to_refresh {
        if let Some(handle) = WindowRegistry::window_for(cx, ws) {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| window.refresh());
            });
        }
    }
}

pub(crate) fn clear_preview_for_source(cx: &mut App, source: WorkspaceId) {
    let owned = cx
        .try_global::<CrossWindowDockPreview>()
        .and_then(|p| p.current)
        .is_some_and(|curr| curr.source == source);
    if owned {
        set_preview(cx, None);
    }
}

pub(crate) fn preview_for(cx: &App, target: WorkspaceId) -> Option<Point<Pixels>> {
    cx.try_global::<CrossWindowDockPreview>()
        .and_then(|p| p.current)
        .filter(|curr| curr.target == target)
        .map(|curr| curr.pointer)
}

/// Whether `pointer` (in source-window-local coordinates) has travelled past
/// [`TEAR_OFF_MARGIN`] outside `viewport`.
pub(crate) fn is_outside_window(pointer: Point<Pixels>, viewport: Size<Pixels>) -> bool {
    let margin = px(TEAR_OFF_MARGIN);
    pointer.x < -margin
        || pointer.x > viewport.width + margin
        || pointer.y < -margin
        || pointer.y > viewport.height + margin
}

/// Computes the bounds for a newly torn-off window anchored near `screen_pos`,
/// clamped so its titlebar stays reachable inside the containing display.
pub(crate) fn detached_window_bounds(
    screen_pos: Point<Pixels>,
    source_size: Size<Pixels>,
    displays: &[Bounds<Pixels>],
) -> Bounds<Pixels> {
    let display = displays
        .iter()
        .copied()
        .find(|d| d.contains(&screen_pos))
        .or_else(|| displays.first().copied());

    let mut width = source_size.width.max(px(MIN_SIZE.0));
    let mut height = source_size.height.max(px(MIN_SIZE.1));
    if let Some(d) = display {
        width = width.min(d.size.width.max(px(MIN_SIZE.0)));
        height = height.min(d.size.height.max(px(MIN_SIZE.1)));
    }

    let mut origin = point(
        screen_pos.x - width / 2.,
        screen_pos.y - px(TITLE_BAR_HEIGHT / 2.),
    );
    if let Some(d) = display {
        let max_x = (d.right() - width).max(d.left());
        let max_y = (d.bottom() - height).max(d.top());
        origin.x = origin.x.clamp(d.left(), max_x);
        origin.y = origin.y.clamp(d.top(), max_y);
    }

    Bounds {
        origin,
        size: size(width, height),
    }
}

/// Finds the topmost (most recently active) open tty7 window on the same host
/// as `source` that contains the cursor, returning `(target_workspace, local_pointer)`.
///
/// When `physical_cursor` is supplied (Windows native window move), each
/// candidate window's own `live_scale_factor` converts the physical cursor
/// point into that window's exact logical coordinate space.
pub(crate) fn find_target_window(
    cx: &mut App,
    source: WorkspaceId,
    screen_pos: Option<Point<Pixels>>,
    physical_cursor: Option<(i32, i32)>,
) -> Option<(WorkspaceId, Point<Pixels>)> {
    if !cx.has_global::<WindowRegistry>() {
        return None;
    }
    let source_host = WorkspaceStore::host_of(cx, source);
    let windows = WindowRegistry::open_window_handles(cx);

    let mut best: Option<(WorkspaceId, Point<Pixels>, u64)> = None;
    for (ws, _handle, weak) in windows {
        if ws == source {
            continue;
        }
        if WorkspaceStore::host_of(cx, ws) != source_host {
            continue;
        }
        let Some(other_app) = weak.upgrade() else {
            continue;
        };
        let (bounds, scale) = {
            let other = other_app.read(cx);
            (other.live_bounds, other.live_scale_factor.max(0.5))
        };
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            continue;
        }
        let pos = match (physical_cursor, screen_pos) {
            (Some((px_x, px_y)), _) => point(px(px_x as f32 / scale), px(px_y as f32 / scale)),
            (None, Some(pos)) => pos,
            (None, None) => continue,
        };
        if !bounds.contains(&pos) {
            continue;
        }
        let local = pos - bounds.origin;
        let recency = WorkspaceStore::all(cx)
            .get(ws)
            .map(|v| v.last_active)
            .unwrap_or_default();
        if best.is_none_or(|(_, _, best_recency)| recency >= best_recency) {
            best = Some((ws, local, recency));
        }
    }
    best.map(|(ws, local, _)| (ws, local))
}

/// Whether a native window drag of `source` over `target` at `local_pointer`
/// should offer to dock `source`'s tabs into `target`.
///
/// Detached windows and single-tab windows dock anywhere inside the target
/// window. Multi-tab non-detached windows only dock when dragged directly onto
/// the target window's sidebar / top tab strip, avoiding accidental merges when
/// merely arranging two full workspaces on screen.
pub(crate) fn window_drag_may_dock(
    source_detached: bool,
    source_user_tabs: usize,
    target_app: &Entity<Tty7App>,
    local_pointer: Point<Pixels>,
    cx: &App,
) -> bool {
    if source_detached || source_user_tabs <= 1 {
        return true;
    }
    target_app.read(cx).pointer_in_tab_bar(local_pointer, cx)
}

impl Tty7App {
    /// Number of real user-facing tabs in this window (excluding hidden
    /// subagent child tabs).
    pub(crate) fn user_tab_count(&self) -> usize {
        self.tabs
            .iter()
            .filter(|tab| tab.subagent_of.is_none())
            .count()
    }

    /// Rough hit-test for whether `pointer` (in this window's local
    /// coordinates) sits over the sidebar or top tab strip.
    pub(crate) fn pointer_in_tab_bar(&self, pointer: Point<Pixels>, cx: &App) -> bool {
        if self.sidebar_open(cx) {
            let sidebar_w = self.sidebar_width.get().max(180.);
            if pointer.x >= px(0.) && pointer.x <= px(sidebar_w) {
                return true;
            }
        }
        pointer.y >= px(0.) && pointer.y <= px(TITLE_BAR_HEIGHT + 12.)
    }

    /// Evaluates whether an active GPUI drag (`DragTab` or `DragPane`) is
    /// currently targeting another tty7 window or tearing off outside this
    /// window. Returns `true` when cross-window handling claims the drag.
    pub(crate) fn update_cross_window_drag(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.cross_window_drop.set(None);

        let payload = if let Some(tab_id) = crate::ui::reorder::dragged_tab(&self.reorder) {
            Some(DragPayload::Tab(tab_id))
        } else {
            crate::ui::pane_drag::lifted(&self.pane_drag).map(DragPayload::Pane)
        };
        let Some(payload) = payload else {
            clear_preview_for_source(cx, self.workspace);
            return false;
        };

        let pointer = window.mouse_position();
        let viewport = window.viewport_size();
        let screen_pos = window.bounds().origin + pointer;
        #[cfg(target_os = "windows")]
        let physical_cursor = (!cfg!(test)).then(win32::cursor_pos).flatten();
        #[cfg(not(target_os = "windows"))]
        let physical_cursor: Option<(i32, i32)> = None;

        // First: check if pointer is over another open compatible tty7 window
        // (even if two windows sit flush side-by-side with 0px gap).
        if let Some((target_ws, local_pointer)) =
            find_target_window(cx, self.workspace, Some(screen_pos), physical_cursor)
        {
            self.cross_window_drop.set(Some(CrossWindowDrop::DockInto {
                payload,
                target: target_ws,
                pointer: local_pointer,
            }));
            set_preview(
                cx,
                Some(CrossWindowDockTarget {
                    source: self.workspace,
                    target: target_ws,
                    pointer: local_pointer,
                }),
            );
            return true;
        }

        clear_preview_for_source(cx, self.workspace);

        // Second: check if pointer has left this window past the tear-off margin.
        if is_outside_window(pointer, viewport) {
            let can_tear_off = match payload {
                DragPayload::Tab(_) => self.user_tab_count() > 1,
                DragPayload::Pane(_) => {
                    let active_several = self
                        .tabs
                        .get(self.active)
                        .is_some_and(|tab| tab.pane.leaves().len() > 1);
                    active_several || self.user_tab_count() > 1
                }
            };
            if can_tear_off {
                self.cross_window_drop.set(Some(CrossWindowDrop::NewWindow {
                    payload,
                    screen_pos,
                }));
                return true;
            }
        }

        false
    }

    /// Paints the dock overlay and insertion caret when another window (or a
    /// tab/pane dragged from another window) is hovering over this window.
    pub(crate) fn render_cross_window_dock_overlay(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<AnyElement> {
        let pointer = preview_for(cx, self.workspace)?;
        let accent = cx.theme().drag_border;
        let caret = self
            .detach_slot_at(pointer, window, cx)
            .map(|(_, caret)| caret);

        let badge = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(12.))
            .py(px(6.))
            .rounded(px(999.))
            .border_1()
            .border_color(accent)
            .bg(cx.theme().popover.opacity(0.95))
            .text_color(cx.theme().foreground)
            .text_size(px(12.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .shadow(vec![gpui::BoxShadow {
                color: gpui::rgb(0x000000).opacity(0.32).into(),
                offset: point(px(0.), px(6.)),
                blur_radius: px(18.),
                spread_radius: px(0.),
                inset: false,
            }])
            .child(div().size(px(7.)).rounded_full().bg(accent))
            .child(t(L10nKey::DockAsTabHint));

        Some(
            div()
                .absolute()
                .inset_0()
                .when(cfg!(test), |d| {
                    d.debug_selector(|| "cross-window-dock-overlay".into())
                })
                .child(
                    div()
                        .absolute()
                        .inset(px(3.))
                        .rounded(px(10.))
                        .border_2()
                        .border_color(accent.opacity(0.85))
                        .bg(accent.opacity(0.05)),
                )
                .when_some(caret, |overlay, caret| {
                    overlay.child(
                        div()
                            .absolute()
                            .left(caret.origin.x)
                            .top(caret.origin.y)
                            .w(caret.size.width)
                            .h(caret.size.height)
                            .rounded_full()
                            .bg(accent),
                    )
                })
                .child(
                    div()
                        .absolute()
                        .top(px(TITLE_BAR_HEIGHT + 10.))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(badge),
                )
                .into_any_element(),
        )
    }

    /// Called from `observe_window_bounds` whenever this window moves or
    /// resizes. On Windows, detects a native titlebar window drag and watches
    /// for release over another compatible tty7 window to re-dock as tab(s).
    pub(crate) fn on_window_bounds_moved(
        &mut self,
        previous_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = window.bounds();
        self.live_bounds = current;
        self.live_scale_factor = window.scale_factor();

        if cfg!(test) {
            return;
        }
        if current.origin == previous_bounds.origin || current.size != previous_bounds.size {
            return;
        }
        if self.user_tab_count() == 0
            || !cx.has_global::<WindowRegistry>()
            || WindowRegistry::count(cx) <= 1
        {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            if !win32::left_mouse_down() {
                return;
            }
            let source_ws = self.workspace;
            let source_detached = self.detached_from_tab;
            let source_user_tabs = self.user_tab_count();
            if let Some(phys) = win32::cursor_pos() {
                let target = find_target_window(cx, source_ws, None, Some(phys)).filter(
                    |(target_ws, local)| {
                        WindowRegistry::app_for(cx, *target_ws)
                            .and_then(|weak| weak.upgrade())
                            .is_some_and(|target_app| {
                                window_drag_may_dock(
                                    source_detached,
                                    source_user_tabs,
                                    &target_app,
                                    *local,
                                    cx,
                                )
                            })
                    },
                );
                set_preview(
                    cx,
                    target.map(|(target_ws, pointer)| CrossWindowDockTarget {
                        source: source_ws,
                        target: target_ws,
                        pointer,
                    }),
                );
            }

            if self.window_drag_watching.get() {
                return;
            }
            self.window_drag_watching.set(true);
            let watching = self.window_drag_watching.clone();
            let source_app = cx.entity().downgrade();
            let source_handle = window.window_handle();
            cx.spawn(async move |_this, cx| {
                // Poll at ~60Hz while the user holds the mouse button during
                // Windows's modal WM_ENTERSIZEMOVE move loop. Once released,
                // commit the dock if the cursor is over a valid target window.
                let mut ticks: u32 = 0;
                const MAX_TICKS: u32 = 60 * 60; // 60s safety bound
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(16))
                        .await;
                    ticks += 1;
                    let still_down = win32::left_mouse_down();
                    let phys = win32::cursor_pos();

                    let done = cx
                        .update(|cx| {
                            let Some(app) = source_app.upgrade() else {
                                clear_preview_for_source(cx, source_ws);
                                watching.set(false);
                                return true;
                            };
                            let (detached, user_tabs) = {
                                let read = app.read(cx);
                                (read.detached_from_tab, read.user_tab_count())
                            };
                            if user_tabs == 0 || ticks >= MAX_TICKS {
                                clear_preview_for_source(cx, source_ws);
                                watching.set(false);
                                return true;
                            }
                            let target = phys.and_then(|phys| {
                                find_target_window(cx, source_ws, None, Some(phys)).filter(
                                    |(target_ws, local)| {
                                        WindowRegistry::app_for(cx, *target_ws)
                                            .and_then(|weak| weak.upgrade())
                                            .is_some_and(|target_app| {
                                                window_drag_may_dock(
                                                    detached,
                                                    user_tabs,
                                                    &target_app,
                                                    *local,
                                                    cx,
                                                )
                                            })
                                    },
                                )
                            });
                            if still_down {
                                set_preview(
                                    cx,
                                    target.map(|(target_ws, pointer)| CrossWindowDockTarget {
                                        source: source_ws,
                                        target: target_ws,
                                        pointer,
                                    }),
                                );
                                false
                            } else {
                                clear_preview_for_source(cx, source_ws);
                                watching.set(false);
                                // Guard against Escape-cancelled moves: if Windows
                                // snapped the window back away from the cursor, do
                                // not dock it into whatever happens to sit under
                                // the pointer.
                                let near_source = phys.is_some_and(|(px_x, px_y)| {
                                    let read = app.read(cx);
                                    let scale = read.live_scale_factor.max(0.5);
                                    let cursor = point(px(px_x as f32 / scale), px(px_y as f32 / scale));
                                    let slack = px(32.);
                                    let b = read.live_bounds;
                                    cursor.x >= b.left() - slack
                                        && cursor.x <= b.right() + slack
                                        && cursor.y >= b.top() - slack
                                        && cursor.y <= b.bottom() + slack
                                });
                                if near_source
                                    && let Some((target_ws, local_pointer)) = target
                                {
                                    dock_window_into(
                                        app,
                                        source_handle,
                                        target_ws,
                                        local_pointer,
                                        cx,
                                    );
                                }
                                true
                            }
                        });
                    if done {
                        break;
                    }
                }
            })
            .detach();
        }
    }
}

/// Executes a completed cross-window drop outside `render()` (called via
/// `cx.defer` once GPUI has ended the drag).
pub(crate) fn execute_cross_window_drop(
    source_app: Entity<Tty7App>,
    source_handle: AnyWindowHandle,
    drop: CrossWindowDrop,
    cx: &mut App,
) {
    let source_ws = source_app.read(cx).workspace;
    clear_preview_for_source(cx, source_ws);

    match drop {
        CrossWindowDrop::NewWindow {
            payload,
            screen_pos,
        } => match payload {
            DragPayload::Tab(tab_id) => {
                tear_off_tab_to_new_window(source_app, source_handle, tab_id, screen_pos, cx);
            }
            DragPayload::Pane(pane_id) => {
                tear_off_pane_to_new_window(source_app, source_handle, pane_id, screen_pos, cx);
            }
        },
        CrossWindowDrop::DockInto {
            payload,
            target,
            pointer,
        } => match payload {
            DragPayload::Tab(tab_id) => {
                transfer_tab_to_window(source_app, source_handle, tab_id, target, pointer, cx);
            }
            DragPayload::Pane(pane_id) => {
                transfer_pane_to_window(source_app, source_handle, pane_id, target, pointer, cx);
            }
        },
    }
}

/// Detaches `tab_id` from `source_app` into a brand new window anchored near
/// `screen_pos`. Refused if `source_app` has only one user tab left.
pub(crate) fn tear_off_tab_to_new_window(
    source_app: Entity<Tty7App>,
    source_handle: AnyWindowHandle,
    tab_id: TabId,
    screen_pos: Point<Pixels>,
    cx: &mut App,
) -> Option<WorkspaceId> {
    if source_app.read(cx).user_tab_count() <= 1 {
        return None;
    }
    let source_ws = source_app.read(cx).workspace;
    let source_size = source_app.read(cx).live_bounds.size;
    let taken = source_handle
        .update(cx, |_, window, cx| {
            source_app.update(cx, |app, cx| {
                app.take_tab_for_transfer(tab_id, window, cx)
            })
        })
        .ok()
        .flatten()?;
    let (tab, children) = taken;
    let displays: Vec<Bounds<Pixels>> = cx.displays().iter().map(|d| d.bounds()).collect();
    let bounds = detached_window_bounds(screen_pos, source_size, &displays);
    crate::ui::windows::open_with_tab(cx, tab, children, bounds, source_ws)
}

/// Detaches `pane_id` from `source_app` into a brand new window near
/// `screen_pos`. If `pane_id` is in a split, only that pane leaves; if it is
/// the only pane of its tab, the whole tab detaches (provided another user tab
/// remains in `source_app`).
pub(crate) fn tear_off_pane_to_new_window(
    source_app: Entity<Tty7App>,
    source_handle: AnyWindowHandle,
    pane_id: EntityId,
    screen_pos: Point<Pixels>,
    cx: &mut App,
) -> Option<WorkspaceId> {
    let source_ws = source_app.read(cx).workspace;
    let source_size = source_app.read(cx).live_bounds.size;
    let taken = source_handle
        .update(cx, |_, window, cx| {
            source_app.update(cx, |app, cx| {
                app.take_pane_for_transfer(pane_id, true, window, cx)
            })
        })
        .ok()
        .flatten()?;
    let (tab, children) = taken;
    let displays: Vec<Bounds<Pixels>> = cx.displays().iter().map(|d| d.bounds()).collect();
    let bounds = detached_window_bounds(screen_pos, source_size, &displays);
    crate::ui::windows::open_with_tab(cx, tab, children, bounds, source_ws)
}

/// Moves `tab_id` from `source_app` into `target_ws` at the slot corresponding
/// to `target_pointer`, activating it there and closing the source window if it
/// now has no user tabs left.
pub(crate) fn transfer_tab_to_window(
    source_app: Entity<Tty7App>,
    source_handle: AnyWindowHandle,
    tab_id: TabId,
    target_ws: WorkspaceId,
    target_pointer: Point<Pixels>,
    cx: &mut App,
) -> bool {
    let source_ws = source_app.read(cx).workspace;
    if source_ws == target_ws
        || WorkspaceStore::host_of(cx, source_ws) != WorkspaceStore::host_of(cx, target_ws)
    {
        return false;
    }
    let Some(target_handle) = WindowRegistry::window_for(cx, target_ws) else {
        return false;
    };
    let Some(target_app) = WindowRegistry::app_for(cx, target_ws).and_then(|w| w.upgrade()) else {
        return false;
    };

    let taken = source_handle
        .update(cx, |_, window, cx| {
            source_app.update(cx, |app, cx| {
                app.take_tab_for_transfer(tab_id, window, cx)
            })
        })
        .ok()
        .flatten();
    let Some((tab, children)) = taken else {
        return false;
    };

    let landed = target_handle
        .update(cx, |_, target_window, cx| {
            target_app.update(cx, |target, cx| {
                let insert_at = target.dock_insert_index(target_pointer, target_window, cx);
                target.receive_transferred_tabs(
                    vec![(tab, children)],
                    0,
                    insert_at,
                    source_ws,
                    target_window,
                    cx,
                );
            });
            target_window.activate_window();
            true
        })
        .unwrap_or(false);

    if landed && source_app.read(cx).user_tab_count() == 0 {
        let _ = source_handle.update(cx, |_, window, cx| {
            source_app.update(cx, |app, cx| app.close_window(window, cx));
        });
    }
    landed
}

/// Moves `pane_id` from `source_app` into `target_ws` as a tab at
/// `target_pointer`. If `pane_id` was the only pane of the last tab in
/// `source_app`, closes the now-empty source window.
pub(crate) fn transfer_pane_to_window(
    source_app: Entity<Tty7App>,
    source_handle: AnyWindowHandle,
    pane_id: EntityId,
    target_ws: WorkspaceId,
    target_pointer: Point<Pixels>,
    cx: &mut App,
) -> bool {
    let source_ws = source_app.read(cx).workspace;
    if source_ws == target_ws
        || WorkspaceStore::host_of(cx, source_ws) != WorkspaceStore::host_of(cx, target_ws)
    {
        return false;
    }
    let Some(target_handle) = WindowRegistry::window_for(cx, target_ws) else {
        return false;
    };
    let Some(target_app) = WindowRegistry::app_for(cx, target_ws).and_then(|w| w.upgrade()) else {
        return false;
    };

    let taken = source_handle
        .update(cx, |_, window, cx| {
            source_app.update(cx, |app, cx| {
                app.take_pane_for_transfer(pane_id, false, window, cx)
            })
        })
        .ok()
        .flatten();
    let Some((tab, children)) = taken else {
        return false;
    };

    let landed = target_handle
        .update(cx, |_, target_window, cx| {
            target_app.update(cx, |target, cx| {
                let insert_at = target.dock_insert_index(target_pointer, target_window, cx);
                target.receive_transferred_tabs(
                    vec![(tab, children)],
                    0,
                    insert_at,
                    source_ws,
                    target_window,
                    cx,
                );
            });
            target_window.activate_window();
            true
        })
        .unwrap_or(false);

    if landed && source_app.read(cx).user_tab_count() == 0 {
        let _ = source_handle.update(cx, |_, window, cx| {
            source_app.update(cx, |app, cx| app.close_window(window, cx));
        });
    }
    landed
}

/// Docks every user tab of `source_app` back into `target_ws` at
/// `target_pointer` and closes `source_handle`. Used when an external window is
/// dragged back into another tty7 window.
pub(crate) fn dock_window_into(
    source_app: Entity<Tty7App>,
    source_handle: AnyWindowHandle,
    target_ws: WorkspaceId,
    target_pointer: Point<Pixels>,
    cx: &mut App,
) -> bool {
    let source_ws = source_app.read(cx).workspace;
    if source_ws == target_ws
        || WorkspaceStore::host_of(cx, source_ws) != WorkspaceStore::host_of(cx, target_ws)
    {
        return false;
    }
    let Some(target_handle) = WindowRegistry::window_for(cx, target_ws) else {
        return false;
    };
    let Some(target_app) = WindowRegistry::app_for(cx, target_ws).and_then(|w| w.upgrade()) else {
        return false;
    };

    let drained = source_handle
        .update(cx, |_, window, cx| {
            source_app.update(cx, |app, cx| app.take_all_tabs_for_transfer(window, cx))
        })
        .ok();
    let Some((bundles, active_offset)) = drained else {
        return false;
    };
    if bundles.is_empty() {
        return false;
    }

    let landed = target_handle
        .update(cx, |_, target_window, cx| {
            target_app.update(cx, |target, cx| {
                let insert_at = target.dock_insert_index(target_pointer, target_window, cx);
                target.receive_transferred_tabs(
                    bundles,
                    active_offset,
                    insert_at,
                    source_ws,
                    target_window,
                    cx,
                );
            });
            target_window.activate_window();
            true
        })
        .unwrap_or(false);

    if landed {
        let _ = source_handle.update(cx, |_, window, cx| {
            source_app.update(cx, |app, cx| app.close_window(window, cx));
        });
    }
    landed
}

#[cfg(target_os = "windows")]
mod win32 {
    const VK_LBUTTON: i32 = 0x01;

    #[repr(C)]
    #[derive(Default)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetAsyncKeyState(vkey: i32) -> i16;
        fn GetCursorPos(point: *mut Point) -> i32;
    }

    pub(super) fn left_mouse_down() -> bool {
        unsafe { GetAsyncKeyState(VK_LBUTTON) < 0 }
    }

    pub(super) fn cursor_pos() -> Option<(i32, i32)> {
        let mut pt = Point::default();
        let ok = unsafe { GetCursorPos(&mut pt) };
        (ok != 0).then_some((pt.x, pt.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds {
            origin: point(px(x), px(y)),
            size: size(px(w), px(h)),
        }
    }

    #[test]
    fn tear_off_margin_ignores_small_edge_brushes_and_catches_real_pulls() {
        let vp = size(px(1200.), px(800.));
        assert!(!is_outside_window(point(px(10.), px(200.)), vp));
        assert!(!is_outside_window(point(px(-5.), px(200.)), vp));
        assert!(!is_outside_window(point(px(-24.), px(200.)), vp));
        assert!(is_outside_window(point(px(-25.), px(200.)), vp));
        assert!(is_outside_window(point(px(1225.), px(200.)), vp));
        assert!(is_outside_window(point(px(400.), px(-25.)), vp));
        assert!(is_outside_window(point(px(400.), px(825.)), vp));
    }

    #[test]
    fn detached_bounds_center_on_drop_and_clamp_to_display() {
        let display = rect(0., 0., 1920., 1080.);
        let b = detached_window_bounds(
            point(px(1000.), px(300.)),
            size(px(1000.), px(700.)),
            &[display],
        );
        assert_eq!(b.size, size(px(1000.), px(700.)));
        assert_eq!(b.origin.x, px(500.));
        assert_eq!(b.origin.y, px(300. - TITLE_BAR_HEIGHT / 2.));

        // Near top-left corner: clamped inside the display so the titlebar stays reachable.
        let near_edge = detached_window_bounds(
            point(px(10.), px(5.)),
            size(px(1000.), px(700.)),
            &[display],
        );
        assert_eq!(near_edge.origin, point(px(0.), px(0.)));

        // Undersized source grows to MIN_SIZE.
        let tiny = detached_window_bounds(
            point(px(500.), px(400.)),
            size(px(300.), px(200.)),
            &[display],
        );
        assert_eq!(tiny.size, size(px(MIN_SIZE.0), px(MIN_SIZE.1)));
    }

    #[gpui::test]
    fn dragging_sidebar_tab_outside_window_opens_new_window_and_redocks_back(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{Modifiers, MouseButton, VisualContext as _};

        crate::core::config::pin_test_config_dir();
        cx.update(WindowRegistry::init);
        let (main_app, mut main_vcx, _streams) =
            crate::ui::app::test_window::harness_with_tabs(cx, 2);
        let main_handle = main_vcx.window_handle();
        let (main_ws, second_pane_id) = main_app.update_in(&mut main_vcx, |app, _, cx| {
            app.tabs[0].name = Some("alpha".into());
            app.tabs[1].name = Some("beta".into());
            let weak = cx.entity().downgrade();
            WindowRegistry::register(cx, app.workspace, main_handle, weak);
            cx.notify();
            (
                app.workspace,
                app.tabs[1].pane.first_leaf().unwrap().entity_id(),
            )
        });
        main_vcx.run_until_parked();

        // 1. Small edge brush (< TEAR_OFF_MARGIN) must NOT tear off.
        let row1 = main_vcx
            .debug_bounds("sidebar-row-1")
            .expect("second sidebar row is drawn");
        main_vcx.simulate_mouse_down(row1.center(), MouseButton::Left, Modifiers::none());
        main_vcx.simulate_mouse_move(
            point(px(-10.), row1.center().y),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        main_vcx.run_until_parked();
        main_vcx.simulate_mouse_up(
            point(px(-10.), row1.center().y),
            MouseButton::Left,
            Modifiers::none(),
        );
        main_vcx.run_until_parked();
        assert_eq!(cx.update(WindowRegistry::count), 1);
        assert_eq!(main_app.read_with(&main_vcx, |app, _| app.tabs.len()), 2);

        // 2. Deliberate pull outside the window (> TEAR_OFF_MARGIN) tears off into a new window.
        let row1 = main_vcx
            .debug_bounds("sidebar-row-1")
            .expect("second sidebar row still drawn");
        let outside = point(px(-80.), row1.center().y);
        main_vcx.simulate_mouse_down(row1.center(), MouseButton::Left, Modifiers::none());
        main_vcx.simulate_mouse_move(outside, Some(MouseButton::Left), Modifiers::none());
        main_vcx.run_until_parked();
        main_vcx.simulate_mouse_up(outside, MouseButton::Left, Modifiers::none());
        main_vcx.run_until_parked();

        assert_eq!(
            cx.update(WindowRegistry::count),
            2,
            "dragging a sidebar tab outside the window must open a new window"
        );
        assert_eq!(main_app.read_with(&main_vcx, |app, _| app.tabs.len()), 1);

        let (ext_ws, ext_handle, ext_app) = cx.update(|cx| {
            WindowRegistry::open_window_handles(cx)
                .into_iter()
                .find(|(ws, _, _)| *ws != main_ws)
                .map(|(ws, h, w)| (ws, h, w.upgrade().expect("external app alive")))
                .expect("detached window registered")
        });

        cx.update(|cx| {
            let ext = ext_app.read(cx);
            assert!(ext.detached_from_tab);
            assert_eq!(ext.tabs.len(), 1);
            assert_eq!(ext.tabs[0].name.as_deref(), Some("beta"));
            assert_eq!(
                ext.tabs[0].pane.first_leaf().unwrap().entity_id(),
                second_pane_id,
                "live terminal entity must move across without respawning"
            );
            assert_eq!(
                ext.tabs[0]
                    .pane
                    .first_leaf()
                    .unwrap()
                    .terminal()
                    .unwrap()
                    .read(cx)
                    .owner_workspace(),
                Some(ext_ws)
            );
        });

        // 3. Re-dock the external window back into the main window.
        let docked = cx.update(|cx| {
            dock_window_into(
                ext_app.clone(),
                ext_handle,
                main_ws,
                point(px(120.), px(200.)),
                cx,
            )
        });
        assert!(docked, "dock_window_into must restore the external window");
        main_vcx.run_until_parked();

        assert_eq!(
            cx.update(WindowRegistry::count),
            1,
            "external window closes once its tab is restored to the main window"
        );
        main_app.read_with(&main_vcx, |app, cx| {
            assert_eq!(app.tabs.len(), 2);
            let restored = app
                .tabs
                .iter()
                .find(|t| t.name.as_deref() == Some("beta"))
                .expect("restored tab present in main window");
            assert_eq!(
                restored.pane.first_leaf().unwrap().entity_id(),
                second_pane_id,
                "restored tab keeps the exact same live terminal entity"
            );
            assert_eq!(
                restored
                    .pane
                    .first_leaf()
                    .unwrap()
                    .terminal()
                    .unwrap()
                    .read(cx)
                    .owner_workspace(),
                Some(main_ws)
            );
        });
    }

    #[gpui::test]
    fn dragging_pane_grip_from_external_window_docks_back_into_main_window(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::VisualContext as _;

        crate::core::config::pin_test_config_dir();
        cx.update(WindowRegistry::init);
        let (main_app, mut main_vcx, _streams) =
            crate::ui::app::test_window::harness_with_tabs(cx, 2);
        let main_handle = main_vcx.window_handle();
        let (main_ws, second_tab_id, second_pane_id) =
            main_app.update_in(&mut main_vcx, |app, _, cx| {
                app.tabs[1].name = Some("external-pane".into());
                let weak = cx.entity().downgrade();
            WindowRegistry::register(cx, app.workspace, main_handle, weak);
                (
                    app.workspace,
                    app.tabs[1].tree_id.get(),
                    app.tabs[1].pane.first_leaf().unwrap().entity_id(),
                )
            });
        main_vcx.run_until_parked();

        let ext_ws = cx
            .update(|cx| {
                tear_off_tab_to_new_window(
                    main_app.clone(),
                    main_handle,
                    second_tab_id,
                    point(px(500.), px(200.)),
                    cx,
                )
            })
            .expect("detached window created");

        let (ext_handle, ext_app) = cx.update(|cx| {
            (
                WindowRegistry::window_for(cx, ext_ws).expect("external handle"),
                WindowRegistry::app_for(cx, ext_ws)
                    .and_then(|w| w.upgrade())
                    .expect("external app"),
            )
        });

        let docked = cx.update(|cx| {
            transfer_pane_to_window(
                ext_app,
                ext_handle,
                second_pane_id,
                main_ws,
                point(px(100.), px(160.)),
                cx,
            )
        });
        assert!(docked);
        main_vcx.run_until_parked();

        assert_eq!(cx.update(WindowRegistry::count), 1);
        main_app.read_with(&main_vcx, |app, _| {
            assert_eq!(app.tabs.len(), 2);
            assert!(app.tabs.iter().any(|t| {
                t.pane
                    .first_leaf()
                    .is_some_and(|leaf| leaf.entity_id() == second_pane_id)
            }));
        });
    }

    #[gpui::test]
    fn cross_host_dock_is_refused(cx: &mut gpui::TestAppContext) {
        use crate::core::session::{RemoteRef, RemoteTarget, WindowView, WindowViews};
        use gpui::VisualContext as _;

        crate::core::config::pin_test_config_dir();
        cx.update(WindowRegistry::init);
        let (local_app, mut local_vcx, _s1) =
            crate::ui::app::test_window::harness_with_pane(cx);
        let (remote_app, mut remote_vcx, _s2) =
            crate::ui::app::test_window::harness_with_pane(cx);
        let local_handle = local_vcx.window_handle();
        let remote_handle = remote_vcx.window_handle();
        let local_ws = local_app.read_with(&local_vcx, |app, _| app.workspace);
        let remote_ws = remote_app.read_with(&remote_vcx, |app, _| app.workspace);

        cx.update(|cx| {
            let mut local_view = WindowView::default();
            local_view.id = local_ws;
            let mut remote_view = WindowView::on_remote(RemoteRef::new(
                RemoteTarget::Wsl {
                    distro: "Ubuntu".into(),
                },
                WorkspaceId::new(),
            ));
            remote_view.id = remote_ws;
            WorkspaceStore::install_for_test(
                cx,
                WindowViews {
                    views: vec![local_view, remote_view],
                    active: Some(local_ws),
                },
            );
            WindowRegistry::register(cx, local_ws, local_handle, local_app.downgrade());
            WindowRegistry::register(cx, remote_ws, remote_handle, remote_app.downgrade());

            assert!(!dock_window_into(
                local_app.clone(),
                local_handle,
                remote_ws,
                point(px(100.), px(100.)),
                cx,
            ));
            assert_eq!(WindowRegistry::count(cx), 2);
        });
    }

    #[gpui::test]
    fn dragging_external_sidebar_tab_over_main_window_shows_preview_and_restores_tab(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{Modifiers, MouseButton, VisualContext as _};

        crate::core::config::pin_test_config_dir();
        cx.update(WindowRegistry::init);
        let (main_app, mut main_vcx, _s1) =
            crate::ui::app::test_window::harness_with_pane(cx);
        let (ext_app, mut ext_vcx, _s2) =
            crate::ui::app::test_window::harness_with_pane(cx);
        let main_handle = main_vcx.window_handle();
        let ext_handle = ext_vcx.window_handle();

        let main_ws = main_app.update_in(&mut main_vcx, |app, _, cx| {
            app.tabs[0].name = Some("main-tab".into());
            let weak = cx.entity().downgrade();
            WindowRegistry::register(cx, app.workspace, main_handle, weak);
            cx.notify();
            app.workspace
        });
        let ext_pane_id = ext_app.update_in(&mut ext_vcx, |app, _, cx| {
            app.tabs[0].name = Some("floating-tab".into());
            app.detached_from_tab = true;
            let weak = cx.entity().downgrade();
            WindowRegistry::register(cx, app.workspace, ext_handle, weak);
            cx.notify();
            app.tabs[0].pane.first_leaf().unwrap().entity_id()
        });
        main_vcx.run_until_parked();
        ext_vcx.run_until_parked();

        // Position the main window to the left of the external window in screen space.
        let ext_origin = ext_app.read_with(&ext_vcx, |app, _| app.live_bounds.origin);
        main_app.update(&mut main_vcx, |app, _| {
            app.live_bounds = Bounds {
                origin: point(ext_origin.x - px(900.), ext_origin.y),
                size: size(px(800.), px(600.)),
            };
        });

        let row0 = ext_vcx
            .debug_bounds("sidebar-row-0")
            .expect("external window sidebar row drawn");
        // Drop point in ext_window local coords that lands inside main_app.live_bounds.
        let into_main = point(px(-500.), px(200.));
        ext_vcx.simulate_mouse_down(row0.center(), MouseButton::Left, Modifiers::none());
        ext_vcx.simulate_mouse_move(into_main, Some(MouseButton::Left), Modifiers::none());
        ext_vcx.run_until_parked();

        // While hovering, main window must receive the dock preview.
        assert!(
            cx.update(|cx| preview_for(cx, main_ws).is_some()),
            "target window must show dock preview while external tab hovers over it"
        );
        main_vcx.refresh();
        main_vcx.run_until_parked();
        assert!(
            main_vcx.debug_bounds("cross-window-dock-overlay").is_some(),
            "dock overlay element is rendered on the target window"
        );
        // `TestWindow` keeps both harnesses at origin (0, 0), so `main`'s
        // render above reset `live_bounds`; restore the simulated screen
        // placement and re-sample the drag position before releasing.
        main_app.update(&mut main_vcx, |app, _| {
            app.live_bounds = Bounds {
                origin: point(ext_origin.x - px(900.), ext_origin.y),
                size: size(px(800.), px(600.)),
            };
        });
        ext_vcx.simulate_mouse_move(into_main, Some(MouseButton::Left), Modifiers::none());
        ext_vcx.run_until_parked();

        // Release -> tab moves into main window, preview clears, external window closes.
        ext_vcx.simulate_mouse_up(into_main, MouseButton::Left, Modifiers::none());
        ext_vcx.run_until_parked();
        main_vcx.run_until_parked();

        assert!(cx.update(|cx| preview_for(cx, main_ws).is_none()));
        assert_eq!(cx.update(WindowRegistry::count), 1);
        main_app.read_with(&main_vcx, |app, _| {
            assert_eq!(app.tabs.len(), 2);
            assert!(app.tabs.iter().any(|t| {
                t.name.as_deref() == Some("floating-tab")
                    && t.pane
                        .first_leaf()
                        .is_some_and(|leaf| leaf.entity_id() == ext_pane_id)
            }));
        });
    }
}
