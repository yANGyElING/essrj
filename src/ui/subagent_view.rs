//! The subagent run viewer.
//!
//! Double-clicking a row in the sidebar's AGENTS section opens a read-only
//! panel showing that subagent's live run — its tool calls, text and, when the
//! subagent stream exposes it, its thinking. The panel is an overlay on the
//! workspace: it never takes width from the terminal grid (unlike the docked
//! document column), because watching a run is a glance, not a reason to
//! reflow the pane it came from.
//!
//! Two layouts, switched at runtime from the header's layout button:
//! - **Float**: a bordered panel over the workspace, draggable by the grip,
//!   background undimmed.
//! - **Edge**: the same panel pinned to the sidebar's right edge, no drag.
//!
//! `subagent_runtime` projects pane-owned observations into this view. The
//! selection stores a stable run identity; updates preserve scroll and folds.
//!
//! Layout and the float position are remembered in the config (`Config`'s
//! `subagent_view_layout` / `subagent_view_pos`), so closing and reopening
//! restores them; only the transient run itself is dropped on close.

use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, MouseButton, ScrollHandle, SharedString, Styled,
    Window, canvas, div, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, h_flex, v_flex};

use crate::core::config::SubagentViewLayout;
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use crate::ui::presets;

/// Accent of the run viewer: the working badge's blue, so the panel's frame
/// and live dots read as the same "running" signal the sidebar already uses.
pub(crate) const ACCENT: u32 = presets::BADGE_WORKING;
/// Frame corner radius — the demo's rounded single-line box.
const RADIUS: f32 = 9.;
/// Float layout width and height.
const FLOAT_W: f32 = 520.;
const FLOAT_H: f32 = 340.;
/// Edge layout width.
const EDGE_W: f32 = 340.;

/// One thing the subagent did, oldest first. UI-facing projection: whoever
/// owns the subagent event stream fills these in.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SubagentEvent {
    /// The task the subagent received: `❯` + yellow, always the first line.
    Prompt { content: SharedString },
    /// A tool call: name plus its arguments, drawn as `└ name args`.
    Tool {
        name: SharedString,
        summary: SharedString,
        status: Option<crate::core::subagents::Status>,
    },
    /// A tool's result: `└` one level deeper, in the result colour.
    Result { content: SharedString },
    /// Ordinary assistant text: `●` + the main foreground colour.
    Text { content: SharedString },
    /// Thinking content — `·` + italic, foldable in the wide viewer.
    Thinking { content: SharedString },
    /// Thinking is happening but its content isn't exposed (L2).
    ThinkingPlaceholder,
}

/// What the viewer renders: one subagent's run so far.
#[derive(Debug, Clone, Default)]
pub(crate) struct SubagentFeed {
    /// Display name (e.g. "Explore").
    pub name: SharedString,
    /// Elapsed label shown at the bottom-right (e.g. "41s").
    pub elapsed: SharedString,
    pub live_time: Option<super::subagent_runtime::LiveTime>,
    /// Whether the run is still going (drives the live dot's breathing).
    pub running: bool,
    /// Oldest-first events.
    pub events: Vec<SubagentEvent>,
    pub event_ids: Vec<String>,
    pub status: Option<crate::core::subagents::Status>,
    pub mode: Option<crate::core::subagents::Mode>,
    pub truncated: bool,
}

/// Per-tab viewer state: only the transient run. The layout and the float
/// position are remembered in the config / app-level cells, so closing the
/// panel drops this — the run — without forgetting how it was laid out.
pub(crate) struct SubagentViewState {
    pub target: Option<crate::ui::subagent_runtime::RunTarget>,
    pub feed: SubagentFeed,
    /// Follow-scroll: pinned to the bottom until the user scrolls up, and back
    /// on when they reach the bottom again.
    pub follow: bool,
    /// The feed's scroll position, kept across re-renders.
    pub scroll: ScrollHandle,
    /// Which thinking blocks (by index) are expanded; the rest fold to one line.
    pub expanded: Vec<usize>,
}

impl SubagentViewState {
    fn new(feed: SubagentFeed) -> Self {
        Self {
            target: None,
            feed,
            follow: true,
            scroll: ScrollHandle::new(),
            expanded: Vec::new(),
        }
    }
}

/// Coordinates are body-local, not viewport-local. Sanitize persisted values
/// before clamping: NaN must never reach the layout engine.
fn float_geometry(area: (f32, f32), pos: (f32, f32)) -> (f32, f32, f32, f32) {
    let finite = |v: f32| if v.is_finite() { v.max(0.) } else { 0. };
    let aw = finite(area.0);
    let ah = finite(area.1);
    let w = FLOAT_W.min(aw);
    let h = FLOAT_H.min(ah);
    (finite(pos.0).min(aw - w), finite(pos.1).min(ah - h), w, h)
}

fn scroll_at_bottom(offset: f32, max: f32) -> bool {
    offset.is_finite() && max.is_finite() && offset <= -max.max(0.) + 2.
}

fn accent() -> gpui::Hsla {
    gpui::rgb(ACCENT).into()
}

impl Tty7App {
    /// The viewer's layout this session: the dragged/app value wins, else the
    /// persisted config default.
    fn subagent_view_layout(&self, cx: &Context<Self>) -> SubagentViewLayout {
        cx.global::<crate::core::config::Config>()
            .subagent_view_layout
    }

    /// The float panel's position: this session's drag wins, else the config's
    /// remembered one, else a sensible default near the top-centre.
    fn subagent_view_pos(&self, window: &Window, cx: &Context<Self>) -> (f32, f32) {
        if let Some(p) = self.subagent_view_pos.get() {
            return p;
        }
        if let Some(p) = cx.global::<crate::core::config::Config>().subagent_view_pos {
            return p;
        }
        // Default: horizontally centred-ish (shifted right of centre), upper.
        let w = window.viewport_size().width.as_f32();
        ((w * 0.5 - FLOAT_W * 0.2).max(24.), 110.)
    }

    /// Open (or switch) the viewer to `feed` on the active tab.
    pub(crate) fn open_subagent_view(&mut self, feed: SubagentFeed, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active) {
            tab.subagent_view = Some(SubagentViewState::new(feed));
            cx.notify();
        }
        // Arm Esc-to-close once, for as long as any viewer is open. An
        // interceptor (not a focused element handler) so Esc works no matter
        // where focus is, and it only consumes the key while a viewer is up —
        // otherwise it falls through to the terminal untouched.
        if self.subagent_view_esc.is_none() {
            let weak = cx.weak_entity();
            let owner = self.subagent_view_window.clone();
            self.subagent_view_esc = Some(cx.intercept_keystrokes(move |ev, window, cx| {
                // Interceptors are app-wide; only this app entity's window
                // may consume the key.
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
                        if this
                            .tabs
                            .get(this.active)
                            .is_some_and(|t| t.subagent_view.is_some())
                        {
                            this.close_subagent_view(cx);
                            cx.stop_propagation();
                        }
                    });
                }
            }));
        }
    }

    /// Close the active tab's viewer. Only the transient run is dropped; the
    /// layout and float position live in the config / app cells and survive.
    pub(crate) fn close_subagent_view(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active)
            && tab.subagent_view.take().is_some()
        {
            cx.notify();
        }
        // Disarm Esc once no tab still has a viewer open.
        if !self.tabs.iter().any(|t| t.subagent_view.is_some()) {
            self.subagent_view_esc.take();
        }
    }

    /// Toggle between Float and Edge, remembering the choice.
    pub(crate) fn toggle_subagent_view_layout(&mut self, cx: &mut Context<Self>) {
        let next = match self.subagent_view_layout(cx) {
            SubagentViewLayout::Float => SubagentViewLayout::Edge,
            SubagentViewLayout::Edge => SubagentViewLayout::Float,
        };
        self.update_config(cx, |cfg| cfg.subagent_view_layout = next);
        cx.notify();
    }

    /// Toggle a thinking block's fold (L1). `ix` is the event's index.
    fn toggle_subagent_thinking(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.tabs.get_mut(self.active)
            && let Some(view) = tab.subagent_view.as_mut()
        {
            if let Some(at) = view.expanded.iter().position(|i| *i == ix) {
                view.expanded.remove(at);
            } else {
                view.expanded.push(ix);
            }
            cx.notify();
        }
    }

    /// Render the active tab's viewer, if any, as an overlay on the workspace.
    pub(crate) fn render_subagent_view(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.tabs.get(self.active)?.subagent_view.as_ref()?;
        self.subagent_view_window
            .set(Some(window.window_handle().window_id()));
        let layout = self.subagent_view_layout(cx);
        let measured = self.pane_area.get().map(|bounds| bounds.size);
        let size = measured.unwrap_or(window.viewport_size());
        let (x, y, fw, fh) = float_geometry(
            (size.width.as_f32(), size.height.as_f32()),
            self.subagent_view_pos(window, cx),
        );
        let (w, h) = match layout {
            SubagentViewLayout::Float => (fw, fh),
            SubagentViewLayout::Edge => {
                let height = size.height.as_f32();
                (
                    EDGE_W.min(fw),
                    if height.is_finite() {
                        (height - 20.).max(0.)
                    } else {
                        0.
                    },
                )
            }
        };
        if layout == SubagentViewLayout::Float {
            self.subagent_view_pos.set(Some((x, y)));
        }
        let focus = cx.focus_handle();
        let panel = self.subagent_panel(layout, w, h, &focus, window, cx);

        // Position the panel as an overlay that does not join normal layout.
        let positioned = match layout {
            SubagentViewLayout::Float => div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(w))
                .h(px(h))
                .child(panel)
                .into_any_element(),
            SubagentViewLayout::Edge => div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(w))
                .pl(px(8.))
                .py(px(10.))
                .child(panel)
                .into_any_element(),
        };

        // The body is measured during layout, after render. Request a fresh
        // render when that measurement changes (including the first frame).
        Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    canvas(
                        move |bounds, window, _| {
                            if measured != Some(bounds.size) {
                                window.refresh();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(positioned)
                .into_any_element(),
        )
    }

    /// The bordered panel body shared by both layouts.
    fn subagent_panel(
        &self,
        layout: SubagentViewLayout,
        w: f32,
        h: f32,
        focus: &FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let float = layout == SubagentViewLayout::Float;
        let view = self
            .tabs
            .get(self.active)
            .and_then(|t| t.subagent_view.as_ref())
            .expect("viewer is rendered only when present");
        let feed = &view.feed;
        let expanded = &view.expanded;
        let follow = view.follow;

        let accent = accent();
        let surface = crate::ui::theme::workspace_surface_color(cx);
        let fg = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let dim = muted.opacity(0.6);
        let mono = self.font_family.clone();
        let rem = window.rem_size().as_f32();
        let (elapsed, stale) = feed
            .live_time
            .map(|clock| clock.sample(super::subagent_runtime::now_ms()))
            .unwrap_or_else(|| (feed.elapsed.clone(), false));
        let running = feed.running && !stale;
        let motion = running && crate::ui::tab_strip::badge_motion_enabled();
        let phase = self
            .activity_clock
            .read(cx)
            .phase(presets::SIDEBAR_BADGE_BREATH_MS);
        let live_alpha = if motion {
            presets::badge_breath_alpha(phase)
        } else {
            1.
        };
        let live_color = if running {
            accent.opacity(live_alpha)
        } else {
            gpui::Hsla::from(muted).opacity(0.5)
        };

        // Header: live dot + name knocks a gap in the top frame line on the
        // left, the layout / close buttons knock one on the right; the line
        // runs through the whitespace between them.
        let name = feed.name.clone();
        let (layout_icon, layout_tip) = match layout {
            SubagentViewLayout::Float => ("⇥", "Pin to edge"),
            SubagentViewLayout::Edge => ("⇧", "Float"),
        };
        let header = h_flex()
            .relative()
            .items_center()
            .gap(px(8.))
            .flex_shrink_0()
            .mt(px(14.))
            .mx(px(10.))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .bg(surface)
                    .px(px(5.))
                    .text_size(px(0.71875 * rem))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(5.))
                            .child(div().relative().text_color(live_color).child("●").when(
                                motion || (running && feed.live_time.is_some()),
                                |dot| {
                                    dot.child(super::activity_clock::ActivityClock::marker(
                                        &self.activity_clock,
                                        if motion {
                                            super::activity_clock::Cadence::Glyph
                                        } else {
                                            super::activity_clock::Cadence::Elapsed
                                        },
                                    ))
                                },
                            ))
                            .child(div().min_w_0().truncate().child(SharedString::from(name))),
                    ),
            )
            .child(div().flex_1())
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(8.))
                    .bg(surface)
                    .px(px(2.))
                    .child(
                        div()
                            .id("subagent-view-layout")
                            .cursor_pointer()
                            .text_color(dim)
                            .text_size(px(0.6875 * rem))
                            .hover(|s| s.text_color(accent))
                            .child(layout_icon)
                            .tooltip(move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(layout_tip).build(window, cx)
                            })
                            .on_click(
                                cx.listener(|this, _, _, cx| this.toggle_subagent_view_layout(cx)),
                            ),
                    )
                    .child(
                        div()
                            .id("subagent-view-close")
                            .cursor_pointer()
                            .text_color(dim)
                            .text_size(px(0.6875 * rem))
                            .hover(|s| s.text_color(cx.theme().danger))
                            .child("✕")
                            .on_click(cx.listener(|this, _, _, cx| this.close_subagent_view(cx))),
                    ),
            );

        // The event feed, in a scrollable area that follows the tail. The
        // scroll wheel turns follow off when the user scrolls up and back on at
        // the bottom; a follow that's still on pins to the tail on new events.
        let scroll = view.scroll.clone();
        if follow {
            scroll.scroll_to_bottom();
        }
        let mut feed_col = v_flex().px(px(12.)).py(px(10.)).gap(px(1.));
        let mode_hint = match feed.mode {
            Some(crate::core::subagents::Mode::File) => Some(L10nKey::SubagentFileMode),
            Some(crate::core::subagents::Mode::Waiting) => Some(L10nKey::SubagentWaiting),
            Some(crate::core::subagents::Mode::Unavailable) => Some(L10nKey::SubagentUnavailable),
            _ => None,
        };
        for key in mode_hint
            .into_iter()
            .chain(feed.truncated.then_some(L10nKey::SubagentTruncated))
        {
            feed_col = feed_col.child(
                div()
                    .text_size(px(0.625 * rem))
                    .text_color(dim)
                    .child(t(key)),
            );
        }
        if feed.events.is_empty() {
            feed_col = feed_col.child(
                div()
                    .text_size(px(0.71875 * rem))
                    .text_color(dim)
                    .child(t(L10nKey::SubagentViewEmpty)),
            );
        } else {
            for (ix, ev) in feed.events.iter().enumerate() {
                feed_col = feed_col.child(self.subagent_event_row(
                    ix,
                    ev,
                    expanded.contains(&ix),
                    accent,
                    muted,
                    dim,
                    &mono,
                    rem,
                    cx,
                ));
            }
        }
        let feed_area = div()
            .flex_1()
            .min_h_0()
            .id("subagent-view-feed")
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .on_scroll_wheel({
                let scroll = scroll.clone();
                cx.listener(move |this, _ev, _window, cx| {
                    if let Some(tab) = this.tabs.get_mut(this.active)
                        && let Some(view) = tab.subagent_view.as_mut()
                    {
                        let off = scroll.offset().y.as_f32();
                        let max = scroll.max_offset().y.as_f32();
                        let at_bottom = scroll_at_bottom(off, max);
                        // Up from the bottom unfollows; landing on the bottom
                        // re-follows.
                        view.follow = at_bottom;
                        cx.notify();
                    }
                })
            })
            .child(feed_col);

        // Footer: full bottom line, elapsed + esc hint pinned right.
        let footer = div().flex_shrink_0().px(px(12.)).pb(px(3.)).child(
            div()
                .flex()
                .justify_end()
                .text_size(px(0.625 * rem))
                .font_family(mono.clone())
                .text_color(dim)
                .child(if running {
                    format!("{elapsed} · esc")
                } else {
                    format!(
                        "{} · {} · esc",
                        (if stale {
                            Some(crate::core::subagents::Status::Interrupted)
                        } else {
                            feed.status
                        })
                        .map(crate::ui::subagent_runtime::status_label)
                        .unwrap_or(t(L10nKey::SubagentDone)),
                        elapsed
                    )
                }),
        );

        // The grip (float only): centred on the top frame line, drag to move.
        let drag = self.subagent_view_drag.clone();
        let pos_cell = self.subagent_view_pos.clone();
        let (x0, y0) = self.subagent_view_pos(window, cx);
        let grip = float.then(|| {
            div()
                .id("subagent-view-grip")
                .absolute()
                .left(px((w - 32.).max(0.) / 2.))
                .w(px(32_f32.min(w)))
                .top_0()
                .h(px(12.))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .cursor(gpui::CursorStyle::OpenHand)
                .on_mouse_down(MouseButton::Left, {
                    let drag = drag.clone();
                    move |ev: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        drag.set(Some((
                            ev.position.x.as_f32(),
                            ev.position.y.as_f32(),
                            x0,
                            y0,
                        )));
                        window.refresh();
                    }
                })
                .child(
                    div()
                        .bg(surface)
                        .px(px(6.))
                        .text_color(accent)
                        .text_size(px(9.))
                        .opacity(0.)
                        .group_hover("subagent-view", |s| s.opacity(1.))
                        .child("⋮⋮"),
                )
        });
        // While a float drag is in flight, track the pointer and update the
        // panel's live position; on release, persist it.
        let area = self.pane_area.clone();
        let drag_layer = (float && self.subagent_view_drag.get().is_some()).then(|| {
            canvas(move |_, _, _| {}, {
                let drag = drag.clone();
                let pos_cell = pos_cell.clone();
                move |_, _, window, _| {
                    window.on_mouse_event({
                        let drag = drag.clone();
                        let pos_cell = pos_cell.clone();
                        let area = area.clone();
                        move |ev: &gpui::MouseMoveEvent, _phase, window, _| {
                            if let Some((mx, my, ox, oy)) = drag.get() {
                                let nx = ox + (ev.position.x.as_f32() - mx);
                                let ny = oy + (ev.position.y.as_f32() - my);
                                let size =
                                    area.get().map(|b| b.size).unwrap_or(window.viewport_size());
                                let (x, y, _, _) = float_geometry(
                                    (size.width.as_f32(), size.height.as_f32()),
                                    (nx, ny),
                                );
                                pos_cell.set(Some((x, y)));
                                window.refresh();
                            }
                        }
                    });
                    window.on_mouse_event({
                        let drag = drag.clone();
                        let pos_cell = pos_cell.clone();
                        move |_: &gpui::MouseUpEvent, _phase, window, cx| {
                            if drag.take().is_some() {
                                window.refresh();
                                if let Some(p) = pos_cell.get() {
                                    cx.global_mut::<crate::core::config::Config>()
                                        .subagent_view_pos = Some(p);
                                    cx.global::<crate::core::config::Config>().save();
                                }
                            }
                        }
                    });
                }
            })
            .absolute()
            .size_full()
        });

        v_flex()
            .id("subagent-view-panel")
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Middle, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .group("subagent-view")
            .track_focus(focus)
            .w(px(w))
            .when(h.is_finite(), |p| p.h(px(h)))
            .when(!h.is_finite(), |p| p.h_full())
            .bg(surface)
            .border_1()
            .border_color(accent)
            .rounded(px(RADIUS))
            .relative()
            .children(grip)
            .child(header)
            .child(feed_area)
            .child(footer)
            .children(drag_layer)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn subagent_event_row(
        &self,
        ix: usize,
        ev: &SubagentEvent,
        expanded: bool,
        accent: gpui::Hsla,
        muted: gpui::Hsla,
        dim: gpui::Hsla,
        mono: &str,
        rem: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // One line grammar is shared with the floating panel: ❯ the task,
        // · thinking, └ a tool call, └ one level deeper its result, ● output.
        // The glyph carries the role, so Chinese and English read the same.
        let size = px(0.6875 * rem);
        let fg = cx.theme().sidebar_foreground;
        let yellow = cx.theme().yellow;
        let teal = cx.theme().cyan;
        let mauve: gpui::Hsla = gpui::rgb(0xbd93f7).into();
        let green = cx.theme().green;
        let line = |st: &str, st_color: gpui::Hsla, indent: f32, body: AnyElement| {
            h_flex()
                .items_baseline()
                .gap(px(8.))
                .pl(px(indent))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(13.))
                        .text_color(st_color)
                        .text_size(size)
                        .font_family(mono.to_string())
                        .child(SharedString::from(st.to_string())),
                )
                .child(body)
                .into_any_element()
        };
        match ev {
            SubagentEvent::Prompt { content } => line(
                "❯",
                yellow,
                0.,
                div()
                    .min_w_0()
                    .text_size(size)
                    .text_color(fg)
                    .child(content.clone())
                    .into_any_element(),
            ),
            SubagentEvent::Tool {
                name,
                summary,
                status,
            } => {
                let ink = match status {
                    Some(crate::core::subagents::Status::Error) => cx.theme().danger,
                    Some(crate::core::subagents::Status::Running) | None => accent,
                    _ => dim,
                };
                let call = if summary.is_empty() || summary.as_ref() == "{}" {
                    name.clone()
                } else {
                    SharedString::from(format!("{name} {summary}"))
                };
                line(
                    "└",
                    ink,
                    8.,
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(size)
                        .font_family(mono.to_string())
                        .text_color(muted)
                        .child(call)
                        .into_any_element(),
                )
            }
            SubagentEvent::Result { content } => line(
                "└",
                teal,
                16.,
                div()
                    .min_w_0()
                    .text_size(size)
                    .text_color(teal.opacity(0.9))
                    .child(content.clone())
                    .into_any_element(),
            ),
            SubagentEvent::Text { content } => line(
                "●",
                green,
                0.,
                div()
                    .min_w_0()
                    .text_size(size)
                    .text_color(fg)
                    .child(content.clone())
                    .into_any_element(),
            ),
            SubagentEvent::Thinking { content } => {
                let body = if expanded {
                    div()
                        .min_w_0()
                        .text_size(size)
                        .italic()
                        .text_color(mauve.opacity(0.85))
                        .child(content.clone())
                        .into_any_element()
                } else {
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(size)
                        .italic()
                        .text_color(mauve.opacity(0.85))
                        .child(content.clone())
                        .into_any_element()
                };
                let fold = div()
                    .id(("subagent-thinking", ix))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .text_color(dim)
                    .text_size(size)
                    .child(if expanded { "▾" } else { "▸" })
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_subagent_thinking(ix, cx)),
                    );
                h_flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(13.))
                            .text_color(mauve)
                            .text_size(size)
                            .font_family(mono.to_string())
                            .child("·"),
                    )
                    .child(body)
                    .child(fold)
                    .into_any_element()
            }
            SubagentEvent::ThinkingPlaceholder => line(
                "·",
                mauve,
                0.,
                div()
                    .min_w_0()
                    .text_size(size)
                    .italic()
                    .text_color(dim)
                    .child(t(L10nKey::SubagentThinking))
                    .into_any_element(),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::app::test_window::harness_with_tabs;

    fn feed(name: &str, running: bool, events: Vec<SubagentEvent>) -> SubagentFeed {
        SubagentFeed {
            name: name.into(),
            elapsed: "41s".into(),
            running,
            events,
            ..Default::default()
        }
    }

    #[test]
    fn float_bounds_clamp_to_body_not_viewport() {
        assert_eq!(
            float_geometry((700., 500.), (999., 999.)),
            (180., 160., 520., 340.)
        );
        assert_eq!(
            float_geometry((240., 100.), (120., 80.)),
            (0., 0., 240., 100.)
        );
        assert_eq!(
            float_geometry((700., 500.), (-10., -50.)),
            (0., 0., 520., 340.)
        );
        assert_eq!(
            float_geometry((700., 500.), (f32::NAN, f32::INFINITY)),
            (0., 0., 520., 340.)
        );
        assert_eq!(
            float_geometry((f32::NAN, -1.), (50., 50.)),
            (0., 0., 0., 0.)
        );
        // A persisted position must be clamped again after a window shrinks.
        let (x, y, _, _) = float_geometry((700., 500.), (180., 160.));
        assert_eq!(float_geometry((550., 360.), (x, y)), (30., 20., 520., 340.));
    }

    #[test]
    fn scroll_follow_accepts_bottom_overshoot_but_not_top() {
        assert!(scroll_at_bottom(-100., 100.));
        assert!(scroll_at_bottom(-130., 100.));
        assert!(scroll_at_bottom(-98., 100.));
        assert!(!scroll_at_bottom(-97., 100.));
        assert!(!scroll_at_bottom(100., 100.));
        assert!(scroll_at_bottom(0., 0.));
        assert!(!scroll_at_bottom(f32::NAN, 100.));
    }

    #[gpui::test]
    fn escape_in_other_window_does_not_close_viewer(cx: &mut gpui::TestAppContext) {
        let (app, mut owner, _s) = harness_with_tabs(cx, 1);
        app.update_in(&mut owner, |app, window, cx| {
            app.open_subagent_view(feed("Explore", true, vec![]), cx);
            app.render_subagent_view(window, cx);
        });
        let (_other, mut other, _other_s) = harness_with_tabs(cx, 1);
        other.simulate_keystrokes("escape");
        app.update_in(&mut owner, |app, _, _| {
            assert!(app.tabs[0].subagent_view.is_some());
        });
        owner.simulate_keystrokes("escape");
        app.update_in(&mut owner, |app, _, _| {
            assert!(app.tabs[0].subagent_view.is_none());
        });
    }

    #[gpui::test]
    fn open_and_close_toggle_the_viewer(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _s) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, _window, cx| {
            assert!(app.tabs[0].subagent_view.is_none());
            app.open_subagent_view(feed("Explore", true, vec![]), cx);
            assert!(app.tabs[0].subagent_view.is_some());
            app.close_subagent_view(cx);
            assert!(app.tabs[0].subagent_view.is_none());
        });
    }

    #[gpui::test]
    fn layout_toggle_remembers_in_config(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _s) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, _window, cx| {
            assert_eq!(app.subagent_view_layout(cx), SubagentViewLayout::Float);
            app.toggle_subagent_view_layout(cx);
            assert_eq!(app.subagent_view_layout(cx), SubagentViewLayout::Edge);
            assert_eq!(
                cx.global::<crate::core::config::Config>()
                    .subagent_view_layout,
                SubagentViewLayout::Edge
            );
        });
    }

    #[gpui::test]
    fn close_does_not_forget_layout_or_pos(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _s) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, _window, cx| {
            app.open_subagent_view(feed("Explore", true, vec![]), cx);
            app.toggle_subagent_view_layout(cx); // → Edge, persisted
            app.subagent_view_pos.set(Some((120., 80.)));
            app.close_subagent_view(cx);
            assert!(app.tabs[0].subagent_view.is_none());
            // Reopen: layout comes from the config (Edge), pos from the cell.
            app.open_subagent_view(feed("Bash", true, vec![]), cx);
            assert_eq!(app.subagent_view_layout(cx), SubagentViewLayout::Edge);
            assert_eq!(app.subagent_view_pos.get(), Some((120., 80.)));
        });
    }

    #[gpui::test]
    fn esc_closes_the_viewer(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _s) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, _window, cx| {
            app.open_subagent_view(feed("Explore", true, vec![]), cx);
        });
        // The harness renders the app tree, recording the owning window for
        // the app-wide Esc interceptor; just send the key.
        vcx.simulate_keystrokes("escape");
        app.update_in(&mut vcx, |app, _window, _cx| {
            assert!(app.tabs[0].subagent_view.is_none(), "Esc closes the viewer");
        });
    }

    #[gpui::test]
    fn thinking_fold_toggles(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _s) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, _window, cx| {
            app.open_subagent_view(
                feed(
                    "Explore",
                    true,
                    vec![SubagentEvent::Thinking {
                        content: "k".into(),
                    }],
                ),
                cx,
            );
            assert!(
                app.tabs[0]
                    .subagent_view
                    .as_ref()
                    .unwrap()
                    .expanded
                    .is_empty()
            );
            app.toggle_subagent_thinking(0, cx);
            assert_eq!(
                app.tabs[0].subagent_view.as_ref().unwrap().expanded,
                vec![0]
            );
            app.toggle_subagent_thinking(0, cx);
            assert!(
                app.tabs[0]
                    .subagent_view
                    .as_ref()
                    .unwrap()
                    .expanded
                    .is_empty()
            );
        });
    }

    #[gpui::test]
    fn feed_drives_running_state(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _s) = harness_with_tabs(cx, 1);
        app.update_in(&mut vcx, |app, _window, cx| {
            app.open_subagent_view(feed("Explore", false, vec![]), cx);
            let running = app.tabs[0].subagent_view.as_ref().unwrap().feed.running;
            assert!(!running, "a finished subagent renders as done, not live");
        });
    }
}
