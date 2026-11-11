//! A transient locator, not a second persistent tab tree.
use std::{cell::Cell, rc::Rc, time::Instant};

use gpui::{
    App, Bounds, Context, EntityId, FocusHandle, IntoElement, MouseButton, Pixels, ScrollHandle,
    SharedString, Window, canvas, div, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, Icon, IconName, h_flex, tooltip::Tooltip, v_flex};
use tty7_core::core::machine::TabId;

use crate::core::cli_agent::{AgentStatus, CLIAgent};
use crate::ui::{
    app::Tty7App,
    i18n::{L10nKey, t},
    pane::PaneSlot,
};

pub(crate) struct PanePicker {
    tab: TabId,
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    trigger: FocusHandle,
    focus: FocusHandle,
    previous: Option<FocusHandle>,
    /// Whether dismissing the list should hand the keyboard back to the icon
    /// it was opened from. False when opening the list also switched to the
    /// session: the terminal that just came on screen is where typing goes.
    restore_trigger: bool,
    selected: Option<EntityId>,
    scroll: ScrollHandle,
}

struct Trigger {
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    focus: FocusHandle,
    /// Whether the pointer is over the stack, and the fan it was at when
    /// that last changed: the cards travel from there, so a pointer that
    /// leaves halfway does not snap them shut first.
    hovered: bool,
    fan_from: f32,
    fan_at: Option<Instant>,
}

impl Trigger {
    /// How far open the fan is, 0 to 1, and whether it is still travelling.
    fn fan(&self) -> (f32, bool) {
        let target = if self.hovered { 1. } else { 0. };
        let Some(at) = self.fan_at else {
            return (target, false);
        };
        let t = at.elapsed().as_secs_f32() * 1000. / STACK_FAN_MS;
        if t >= 1. {
            return (target, false);
        }
        let eased = gpui::ease_out_quint()(t);
        (self.fan_from + (target - self.fan_from) * eased, true)
    }
}

/// The slot a session row's card stack sits in: a front card and the two
/// slivers behind it, each ending [`STACK_STEP`] further right, fill it
/// exactly.
pub(crate) const STACK_SLOT: f32 = 28.;
/// The box the cards are centred in.
const STACK_HEIGHT: f32 = 24.;
/// The front card: the pane in hand.
const STACK_TILE: f32 = 20.;
/// How much further right each card behind ends.
const STACK_STEP: f32 = 4.;
/// How much smaller each card behind is than the one in front of it.
const STACK_SHRINK: f32 = 2.;
/// How far each card behind slides out while the stack is hovered.
const STACK_FAN: f32 = 3.;
/// The fan's travel time, in milliseconds.
const STACK_FAN_MS: f32 = 220.;
/// Cards drawn at most; past that a badge carries the count.
const STACK_LAYERS: usize = 3;
/// A card's corner radius, as a share of its side.
const STACK_RADIUS: f32 = 0.27;

/// The row colours a stack is cut out of. Every card wears a 1px ring of the
/// row's own surface, which is what separates it from the card behind — so
/// the ring has to follow the row through hover, press and selection.
pub(crate) struct StackSurface {
    /// The row's surface as drawn this frame.
    pub(crate) fill: u32,
    /// The row's hover group, for the two states below.
    pub(crate) group: SharedString,
    /// The surface while hovered, when the row does not animate it itself.
    pub(crate) hover: Option<u32>,
    /// The surface while pressed.
    pub(crate) pressed: Option<u32>,
    /// The fill of the total-count badge's chip.
    pub(crate) chip: u32,
    /// The ink of that badge.
    pub(crate) badge_ink: u32,
    /// Whether the rail is dark, which decides who needs a hairline.
    pub(crate) dark: bool,
}

/// One pane as the stack draws it: its program, its run and its connection.
/// Everything here is cheap to read; the picker's own labels are built only
/// when it opens, not on every frame the row is painted.
pub(crate) struct PaneFace {
    pub(crate) agent: Option<CLIAgent>,
    pub(crate) status: Option<AgentStatus>,
    pub(crate) ssh: Option<u32>,
    /// The machine a pane still connecting is dialling.
    pub(crate) machine: Option<SharedString>,
}

impl PaneFace {
    /// What hovering this pane says: the program and its run, the way the
    /// plain avatar named them; a shell names itself after its terminal.
    fn tip(&self) -> String {
        match (
            self.agent,
            crate::ui::tab_strip::agent_status_label(self.status),
        ) {
            (Some(agent), Some(state)) => format!("{} — {state}", agent.display_name()),
            (Some(agent), None) => agent.display_name().to_string(),
            (None, _) => self
                .machine
                .as_ref()
                .map(|machine| machine.to_string())
                .unwrap_or_else(|| crate::terminal::view::DEFAULT_TITLE.to_string()),
        }
    }
}

/// Card `k`'s side and how far into the slot it starts, with the fan open by
/// `fan` (0 to 1). The slivers behind end `STACK_STEP` further right each, so
/// the last one's right edge lands on the slot's.
fn card_metrics(k: usize, fan: f32) -> (f32, f32) {
    let k = k as f32;
    (
        STACK_TILE - k * STACK_SHRINK,
        k * (STACK_STEP + STACK_SHRINK + STACK_FAN * fan),
    )
}

/// What one card is painted with: its field, the ink of the mark on it, the
/// mark's side as a share of the card's, and the mark's optical nudge.
struct CardPaint {
    field: u32,
    ink: u32,
    mark: f32,
    nudge: (f32, f32),
}

fn card_paint(agent: Option<CLIAgent>) -> CardPaint {
    let Some(agent) = agent else {
        // A shell, or a pane still connecting: the terminal's own dark tile.
        // Its mark is the brand chevron, whose ink is 29 of the asset's 46
        // units tall, so the box has to be 0.60 / (29/46) of the card for the
        // chevron itself to be 0.60 of it.
        return CardPaint {
            field: 0x17171A,
            ink: 0xECEAE4,
            mark: 0.60 * 46. / 29.,
            // The brand puts the chevron's centre at 34% of its plate; at
            // card size it keeps most of that bias without crowding the edge.
            nudge: (0.40, 0.),
        };
    };
    let (scale, dx, dy) = agent.mark_geometry();
    let (field, ink) = match crate::ui::presets::agent_plate(agent) {
        // White on pure black is the terminal's card again. These brands
        // (Codex, Grok) take the light card instead, so a sliver of one
        // behind a shell still says which is which.
        (0x000000, 0xFFFFFF) => (0xF4F4F2, 0x111214),
        (field, _) if agent == CLIAgent::Claude => (field, 0xFFF4EC),
        pair => pair,
    };
    let mark = match agent {
        CLIAgent::Claude => 0.62,
        CLIAgent::Codex => 0.60,
        CLIAgent::Pi => 0.50,
        _ => scale * 0.78,
    };
    CardPaint {
        field,
        ink,
        mark,
        nudge: (dx, dy),
    }
}

/// The hairline that keeps a card a card: a dark field on a dark rail and a
/// light one on a light rail would otherwise dissolve into the row. Blended
/// into the field up front, so it is an opaque colour like everything else in
/// the stack.
fn card_edge(field: u32, dark_rail: bool) -> Option<u32> {
    let c = |shift: u32| ((field >> shift) & 0xFF) as f32 / 255.;
    let luma = 0.2126 * c(16) + 0.7152 * c(8) + 0.0722 * c(0);
    let (toward, t) = match (luma < 0.16, luma > 0.8, dark_rail) {
        (true, _, true) => (0xFFFFFF, 0.11),
        (true, _, false) => return None,
        (_, true, true) => (0xFFFFFF, 0.07),
        (_, true, false) => (0x000000, 0.09),
        (_, _, true) => return None,
        (_, _, false) => (0x000000, 0.06),
    };
    Some(crate::ui::presets::mix(field, toward, t))
}

/// One card of the stack, `left` px into the stack's box and centred on its
/// height, wearing the ring that cuts it out of whatever it overlaps.
fn stack_card(
    id: SharedString,
    agent: Option<CLIAgent>,
    size: f32,
    left: f32,
    surface: &StackSurface,
) -> gpui::Stateful<gpui::Div> {
    let paint = card_paint(agent);
    let radius = size * STACK_RADIUS;
    let mark = match agent {
        Some(agent) => {
            let side = size * paint.mark;
            gpui::svg()
                .path(agent.icon_path())
                .absolute()
                .left(px((size - side) / 2. + size * paint.nudge.0))
                .top(px((size - side) / 2. + size * paint.nudge.1))
                .size(px(side))
        }
        None => {
            // The asset is the chevron on its 58×46 brand tile. Place it by
            // the ink, not by the box: the chevron's centre is 19.5 of 58
            // across, and `nudge` says where that centre belongs on the card.
            let h = size * paint.mark;
            let w = h * 58. / 46.;
            gpui::svg()
                .path("icons/tty7-terminal-mark.svg")
                .absolute()
                .left(px(size * paint.nudge.0 - w * 19.5 / 58.))
                .top(px((size - h) / 2.))
                .w(px(w))
                .h(px(h))
        }
    }
    .text_color(gpui::rgb(paint.ink));
    let hover = surface.hover;
    let pressed = surface.pressed;
    div()
        // Stateful only so the ring can answer the row's group states: a
        // plain `Div` is not an interactive element.
        .id(id.clone())
        .absolute()
        .left(px(left - 1.))
        .top(px((STACK_HEIGHT - size) / 2. - 1.))
        .size(px(size + 2.))
        .rounded(px(radius + 1.))
        .bg(gpui::rgb(surface.fill))
        .when_some(hover, |ring, fill| {
            ring.group_hover(surface.group.clone(), move |s| s.bg(gpui::rgb(fill)))
        })
        .when_some(pressed, |ring, fill| {
            ring.group_active(surface.group.clone(), move |s| s.bg(gpui::rgb(fill)))
        })
        .child(
            div()
                .id(SharedString::from(format!("{id}-plate")))
                .when(cfg!(test), {
                    let id = id.clone();
                    move |d| d.debug_selector(move || id.to_string())
                })
                .absolute()
                .left(px(1.))
                .top(px(1.))
                .size(px(size))
                .rounded(px(radius))
                .bg(gpui::rgb(paint.field))
                .child(mark)
                // Over the mark rather than as the card's own border: a
                // border takes layout space, and the mark would sit a pixel
                // off on exactly the cards that have one.
                .children(card_edge(paint.field, surface.dark).map(|edge| {
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(radius))
                        .border_1()
                        .border_color(gpui::rgb(edge))
                })),
        )
}

/// The total-count badge past [`STACK_LAYERS`]: a chip on the stack's
/// bottom-right corner, ringed in the row's surface like the cards.
fn picker_pane_icon(
    id: EntityId,
    slot: &PaneSlot,
    selected: bool,
    group: SharedString,
    cx: &App,
) -> gpui::Div {
    let agent = slot
        .terminal()
        .and_then(|terminal| terminal.read(cx).agent());
    fn pack(c: alacritty_terminal::vte::ansi::Rgb) -> u32 {
        (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b)
    }
    let fill = pack(crate::terminal::palette::hsla_to_rgb(cx.theme().popover));
    // The list's rows light up with the theme's muted surface, so the card's
    // own ring has to follow them, exactly like the demo's `--surface`.
    let muted = cx.theme().muted;
    let lit = crate::ui::presets::mix(
        fill,
        pack(crate::terminal::palette::hsla_to_rgb(muted)),
        muted.a,
    );
    let surface = StackSurface {
        fill: if selected { lit } else { fill },
        group,
        hover: Some(lit),
        pressed: None,
        chip: fill,
        badge_ink: 0xFFFFFF,
        dark: crate::ui::presets::surface_is_dark(cx.theme().popover),
    };
    div()
        .relative()
        .flex_none()
        .w(px(18.))
        .h(px(STACK_HEIGHT))
        .child(stack_card(
            SharedString::from(format!("picker-icon-{}", id.as_u64())),
            agent,
            16.,
            // Centred in the 18px slot the demo gives each list icon.
            1.,
            &surface,
        ))
}

fn count_badge(tab: TabId, count: usize, surface: &StackSurface) -> gpui::Stateful<gpui::Div> {
    let hover = surface.hover;
    let pressed = surface.pressed;
    let group = surface.group.clone();
    div()
        .id(SharedString::from(format!("stack-badge-{tab}")))
        .absolute()
        .right(px(-5.))
        .bottom(px(-3.))
        .p(px(1.5))
        .rounded(px(8.5))
        .bg(gpui::rgb(surface.fill))
        .when_some(hover, |ring, fill| {
            ring.group_hover(group.clone(), move |s| s.bg(gpui::rgb(fill)))
        })
        .when_some(pressed, |ring, fill| {
            ring.group_active(group.clone(), move |s| s.bg(gpui::rgb(fill)))
        })
        .child(
            div()
                .when(cfg!(test), |cell| {
                    cell.debug_selector(move || format!("pane-trigger-count-{tab}").into())
                })
                .min_w(px(13.))
                .h(px(13.))
                .px(px(3.))
                .rounded(px(7.))
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgb(surface.chip))
                .text_size(px(9.))
                .line_height(px(13.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .font_features(gpui::FontFeatures(std::sync::Arc::new(vec![(
                    "tnum".to_string(),
                    1,
                )])))
                .text_color(gpui::rgb(surface.badge_ink))
                .child(count.to_string()),
        )
}

impl Tty7App {
    /// The panes of a session row as the stack draws them, front first: the
    /// pane in hand, then the others in pane order.
    pub(crate) fn tab_pane_faces(&self, index: usize, window: &Window, cx: &App) -> Vec<PaneFace> {
        let Some(tab) = self.tabs.get(index) else {
            return Vec::new();
        };
        let leaves = tab.pane.leaves();
        let focused = if index == self.active {
            self.maximized.as_ref().map(|pane| pane.entity_id())
        } else {
            None
        }
        .or_else(|| {
            tab.pane
                .focused_leaf(window, cx)
                .or_else(|| tab.focus_target())
                .map(|slot| slot.entity_id())
        });
        let mut order: Vec<usize> = (0..leaves.len()).collect();
        if let Some(at) = focused.and_then(|id| leaves.iter().position(|s| s.entity_id() == id)) {
            let at = order.remove(at);
            order.insert(0, at);
        }
        order
            .into_iter()
            .map(|n| {
                let slot = &leaves[n];
                let terminal = slot.terminal();
                PaneFace {
                    agent: terminal.and_then(|t| t.read(cx).agent()),
                    status: terminal.and_then(|t| t.read(cx).agent_session().map(|s| s.status)),
                    ssh: self.pane_ssh_dot(slot, cx),
                    machine: match slot {
                        PaneSlot::Connecting(pending) => Some(pending.read(cx).machine.clone()),
                        PaneSlot::Ready(_) => None,
                    },
                }
            })
            .collect()
    }

    /// The stack's cards, centred in the slot: the front card is the pane in
    /// hand, each one behind is smaller by [`STACK_SHRINK`] and ends
    /// [`STACK_STEP`] further right, so only its edge shows.
    fn stack_body(
        &self,
        tab: TabId,
        panes: &[PaneFace],
        surface: &StackSurface,
        fan: f32,
    ) -> gpui::Div {
        let mut stack = div()
            .relative()
            .flex_none()
            .flex_shrink_0()
            .w(px(STACK_SLOT))
            .h(px(STACK_HEIGHT));
        let showing = panes.len().min(STACK_LAYERS);
        // Back to front, so the pane in hand paints last and on top.
        for k in (0..showing).rev() {
            let (size, left) = card_metrics(k, fan);
            stack = stack.child(stack_card(
                SharedString::from(format!("stack-card-{tab}-{k}")),
                panes[k].agent,
                size,
                left,
                surface,
            ));
        }
        let badged = panes.len() > STACK_LAYERS;
        if badged {
            stack = stack.child(count_badge(tab, panes.len(), surface));
        }
        // The front pane's connection dot, on the front card's corner where
        // the plain avatar kept it. The total badge owns that corner once
        // there is one; two marks would sit on top of each other.
        if let Some(rgb) = panes.first().and_then(|p| p.ssh).filter(|_| !badged) {
            stack = stack.child(
                div()
                    .absolute()
                    .left(px(STACK_TILE - 4.))
                    .top(px((STACK_HEIGHT - STACK_TILE) / 2. + STACK_TILE - 4.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(gpui::rgb(rgb))
                    .border_1()
                    .border_color(gpui::rgb(surface.fill)),
            );
        }
        stack
    }

    /// A session row's leading icon slot: its panes as a Rex-style card stack.
    /// One pane is a single card — the same front card a split row wears, so
    /// adding a pane never makes the icon jump. More than one fans the cards
    /// apart under the pointer and opens the pane picker on click.
    pub(crate) fn pane_stack(
        &self,
        tab: TabId,
        panes: &[PaneFace],
        surface: &StackSurface,
        motion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        if panes.len() <= 1 {
            let tip = panes
                .first()
                .map(PaneFace::tip)
                .unwrap_or_else(|| t(L10nKey::PanePickerTitle).to_string());
            return self
                .stack_body(tab, panes, surface, 0.)
                .id(SharedString::from(format!("pane-stack-{tab}")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .into_any_element();
        }
        let trigger_id = SharedString::from(format!("pane-trigger-{tab}"));
        let state = window.use_keyed_state(trigger_id.clone(), cx, |_, cx| Trigger {
            anchor: Rc::new(Cell::new(None)),
            focus: cx.focus_handle(),
            hovered: false,
            fan_from: 0.,
            fan_at: None,
        });
        let (fan, travelling) = match motion {
            // Respect reduced motion, but keep the affordance: open/close the
            // fan instantly rather than disabling it.
            true => state.read(cx).fan(),
            false => (if state.read(cx).hovered { 1. } else { 0. }, false),
        };
        if travelling {
            window.request_animation_frame();
        }
        let anchor = state.read(cx).anchor.clone();
        let focus = state.read(cx).focus.clone();
        let click_anchor = anchor.clone();
        let click_focus = focus.clone();
        let hover_state = state.clone();
        let tip = format!(
            "{}: {}",
            t(L10nKey::PanePickerTitle),
            panes
                .iter()
                .map(PaneFace::tip)
                .collect::<Vec<_>>()
                .join(" · ")
        );
        self.stack_body(tab, panes, surface, fan)
            .id(trigger_id)
            .when(cfg!(test), |d| {
                d.debug_selector(move || format!("pane-trigger-{tab}").into())
            })
            .track_focus(&focus)
            .tab_index(0)
            .cursor_pointer()
            .child(
                canvas(
                    move |bounds, _, _| anchor.set(Some(bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            // The cards lean apart while the pointer is on the stack: each
            // one travels from where it was, so leaving halfway does not
            // snap them shut first.
            .on_hover(move |hovered: &bool, window, cx| {
                let now = *hovered;
                hover_state.update(cx, |trigger, cx| {
                    if trigger.hovered == now {
                        return;
                    }
                    let (fan, _) = trigger.fan();
                    trigger.fan_from = fan;
                    trigger.fan_at = Some(Instant::now());
                    trigger.hovered = now;
                    cx.notify();
                });
                window.refresh();
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                // Opening the stack of a session that is not on screen
                // switches to it first, the way clicking anywhere else on the
                // row would. Dismissing the list then returns to that
                // session's terminal rather than to this icon.
                let switched = this
                    .tabs
                    .iter()
                    .position(|item| item.tree_id.get() == tab)
                    .filter(|index| *index != this.active)
                    .map(|index| this.activate(index, window, cx))
                    .is_some();
                this.open_pane_picker_with(
                    tab,
                    click_anchor.clone(),
                    click_focus.clone(),
                    !switched,
                    window,
                    cx,
                );
            }))
            .on_key_down(
                cx.listener(move |this, ev: &gpui::KeyDownEvent, window, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        if let Some(index) =
                            this.tabs.iter().position(|item| item.tree_id.get() == tab)
                        {
                            this.activate(index, window, cx);
                        }
                        let state = state.read(cx);
                        this.open_pane_picker(
                            tab,
                            state.anchor.clone(),
                            state.focus.clone(),
                            window,
                            cx,
                        );
                    }
                }),
            )
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .into_any_element()
    }

    fn open_pane_picker(
        &mut self,
        tab: TabId,
        anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
        trigger: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_pane_picker_with(tab, anchor, trigger, true, window, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn open_pane_picker_with(
        &mut self,
        tab: TabId,
        anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
        trigger: FocusHandle,
        restore_trigger: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .pane_picker
            .as_ref()
            .is_some_and(|picker| picker.tab == tab)
        {
            self.close_pane_picker(true, window, cx);
            return;
        }
        let Some(target) = self
            .tabs
            .iter()
            .find(|t| t.tree_id.get() == tab && t.pane.leaves().len() > 1)
        else {
            return;
        };
        let selected = target
            .pane
            .focused_leaf(window, cx)
            .or_else(|| target.focus_target())
            .map(|slot| slot.entity_id());
        let focus = cx.focus_handle();
        let previous = window.focused(cx);
        window.focus(&focus, cx);
        self.pane_picker = Some(PanePicker {
            tab,
            anchor,
            trigger,
            focus,
            previous,
            restore_trigger,
            selected,
            scroll: ScrollHandle::new(),
        });
        // The list is placed from the icon's rectangle on every frame, so a
        // row that is still scrolling into view carries the list with it.
        cx.notify();
    }

    fn close_pane_picker(&mut self, restore: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(picker) = self.pane_picker.take() {
            if restore {
                if picker.restore_trigger
                    && self
                        .tabs
                        .iter()
                        .any(|tab| tab.tree_id.get() == picker.tab && tab.pane.leaves().len() > 1)
                {
                    window.focus(&picker.trigger, cx);
                } else if let Some(previous) = picker.previous {
                    window.focus(&previous, cx);
                } else {
                    self.focus_active(window, cx);
                }
            }
            cx.notify();
        }
    }

    fn choose_picker_pane(
        &mut self,
        tab: TabId,
        leaf: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A stale connecting entity must not resolve to its replacement or a neighbouring row.
        if !self.tabs.iter().any(|target| {
            target.tree_id.get() == tab
                && target
                    .pane
                    .leaves()
                    .iter()
                    .any(|slot| slot.entity_id() == leaf)
        }) {
            return;
        }
        self.close_pane_picker(false, window, cx);
        self.reveal_pane(leaf.as_u64(), window, cx);
    }

    fn close_picker_pane(
        &mut self,
        tab: TabId,
        leaf: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_named_pane(tab, leaf, window, cx);
        if self.sidebar_close_confirm.is_some() {
            self.close_pane_picker(true, window, cx);
            return;
        }
        let Some(target) = self.tabs.iter().find(|target| target.tree_id.get() == tab) else {
            self.close_pane_picker(true, window, cx);
            return;
        };
        let leaves = target.pane.leaves();
        if leaves.len() <= 1 {
            self.close_pane_picker(true, window, cx);
            return;
        }
        if let Some(picker) = self.pane_picker.as_mut() {
            if picker
                .selected
                .is_none_or(|id| !leaves.iter().any(|slot| slot.entity_id() == id))
            {
                picker.selected = leaves.first().map(|slot| slot.entity_id());
                picker.scroll.scroll_to_item(0);
            }
            window.focus(&picker.focus, cx);
            cx.notify();
        }
    }

    fn picker_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.pane_picker.as_ref() else {
            return;
        };
        if key == "escape" {
            self.close_pane_picker(true, window, cx);
            return;
        }
        let Some(tab) = self.tabs.iter().find(|tab| tab.tree_id.get() == picker.tab) else {
            return;
        };
        let ids: Vec<_> = tab
            .pane
            .leaves()
            .iter()
            .map(|slot| slot.entity_id())
            .collect();
        let at = ids
            .iter()
            .position(|id| Some(*id) == picker.selected)
            .unwrap_or(0);
        if matches!(key, "enter" | "delete") {
            if let Some(id) = picker.selected.filter(|id| ids.contains(id)) {
                let tab = picker.tab;
                if key == "enter" {
                    self.choose_picker_pane(tab, id, window, cx);
                } else {
                    self.close_picker_pane(tab, id, window, cx);
                }
            }
            return;
        }
        if ids.is_empty() {
            return;
        }
        let next = match key {
            "up" => at.saturating_sub(1),
            "down" => (at + 1).min(ids.len() - 1),
            "home" => 0,
            "end" => ids.len() - 1,
            _ => return,
        };
        if let Some(picker) = self.pane_picker.as_mut() {
            picker.selected = Some(ids[next]);
            picker.scroll.scroll_to_item(next);
        }
        cx.notify();
    }

    pub(crate) fn render_pane_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let picker = self.pane_picker.as_ref()?;
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.tree_id.get() == picker.tab);
        if index.is_none_or(|i| self.tabs[i].pane.leaves().len() <= 1) {
            self.close_pane_picker(true, window, cx);
            return None;
        }
        let index = index?;
        let tab = &self.tabs[index];
        let leaves = tab.pane.leaves();
        let selected = picker
            .selected
            .filter(|id| leaves.iter().any(|slot| slot.entity_id() == *id));
        let tab_id = picker.tab;
        let anchor = picker.anchor.get()?;
        let focus = picker.focus.clone();
        let current = if index == self.active {
            self.maximized.as_ref().map(|pane| pane.entity_id())
        } else {
            None
        }
        .or_else(|| {
            tab.pane
                .focused_leaf(window, cx)
                .or_else(|| tab.focus_target())
                .map(|slot| slot.entity_id())
        });
        // The demo's popover is 200px wide; GPUI sizes the border box, so the
        // inset and border come out of this width rather than adding to it.
        let viewport = window.viewport_size();
        let width = 200_f32.min((viewport.width.as_f32() - 8.).max(1.));
        let list_height = (leaves.len() as f32 * 28.)
            .min(272.)
            .min((viewport.height.as_f32() - 24.).max(28.));
        let height = list_height + 10.;
        let below = anchor.bottom().as_f32() + 7.;
        let top = if below + height <= viewport.height.as_f32() - 4. {
            below
        } else {
            (anchor.top().as_f32() - height - 7.).max(4.)
        };
        // The trigger already sits 6px in from the session row, as does the
        // demo popover; do not add that inset twice.
        let left = anchor
            .left()
            .as_f32()
            .min(viewport.width.as_f32() - width - 4.)
            .max(4.);
        let mut body = v_flex()
            .id("pane-picker-list")
            .track_scroll(&picker.scroll)
            .max_h(px(list_height))
            .overflow_y_scroll();
        for (n, slot) in leaves.iter().enumerate() {
            let id = slot.entity_id();
            let status = match slot {
                PaneSlot::Connecting(pending) => Some(match &pending.read(cx).state {
                    crate::ui::pending_pane::PendingState::Connecting => crate::ui::i18n::t_fmt(
                        L10nKey::PendingConnecting,
                        &[("machine", pending.read(cx).machine.as_ref())],
                    ),
                    crate::ui::pending_pane::PendingState::Failed(reason) => reason.to_string(),
                }),
                PaneSlot::Ready(terminal) => crate::ui::tab_strip::agent_status_label(
                    terminal.read(cx).agent_session().map(|s| s.status),
                )
                .map(str::to_string),
            };
            let label = self.pane_label(index, slot, n, cx);
            let icon_group = SharedString::from(format!("picker-row-{}", id.as_u64()));
            let close = div()
                .id(("picker-close", id.as_u64() as usize))
                .when(cfg!(test), |d| {
                    d.debug_selector(move || format!("picker-close-{}", id.as_u64()).into())
                })
                .occlude()
                .flex_none()
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|s| s.bg(cx.theme().muted))
                .child(Icon::new(IconName::Close).size(px(13.)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_picker_pane(tab_id, id, window, cx);
                }));
            body = body.child(
                h_flex()
                    .id(("picker-pane", id.as_u64() as usize))
                    .when(cfg!(test), |d| {
                        d.debug_selector(move || format!("picker-pane-{}", id.as_u64()).into())
                    })
                    .h(px(28.))
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .px(px(6.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .group(icon_group.clone())
                    .when(selected == Some(id), |d| d.bg(cx.theme().muted))
                    .hover(|s| s.bg(cx.theme().muted))
                    .child(picker_pane_icon(
                        id,
                        slot,
                        selected == Some(id),
                        icon_group,
                        cx,
                    ))
                    .child(
                        div()
                            .when(cfg!(test), |d| {
                                d.debug_selector(move || {
                                    format!("picker-label-{}", id.as_u64()).into()
                                })
                            })
                            // A name is a name even when the row also has a
                            // status and the current mark: it keeps a stub and
                            // lets the status truncate instead.
                            .min_w(px(24.))
                            .flex_1()
                            .truncate()
                            .child(label),
                    )
                    .when(current == Some(id), |row| {
                        row.child(
                            div()
                                .when(cfg!(test), |d| {
                                    d.debug_selector(move || {
                                        format!("picker-current-{}", id.as_u64()).into()
                                    })
                                })
                                .flex_none()
                                .text_size(px(10.))
                                .text_color(cx.theme().muted_foreground)
                                .child(t(L10nKey::PanePickerCurrent)),
                        )
                    })
                    .children(status.map(|label| {
                        div()
                            .when(cfg!(test), |d| {
                                d.debug_selector(move || {
                                    format!("picker-status-{}", id.as_u64()).into()
                                })
                            })
                            .min_w_0()
                            .max_w(px(width * 0.4))
                            .flex_shrink_1()
                            .truncate()
                            .text_size(px(10.))
                            .text_color(cx.theme().muted_foreground)
                            .child(label)
                    }))
                    .child(close)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.choose_picker_pane(tab_id, id, window, cx);
                    })),
            );
        }
        let card = v_flex()
            .id("pane-picker-popover")
            .when(cfg!(test), |card| {
                card.debug_selector(|| "pane-picker-popover".into())
            })
            .occlude()
            .absolute()
            .top(px(top))
            .left(px(left))
            .w(px(width))
            .p(px(4.))
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(px(8.))
            .shadow_lg()
            .overflow_hidden()
            .text_size(px(12.))
            .text_color(cx.theme().foreground)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(body);
        Some(
            div()
                .id("pane-picker-overlay")
                .absolute()
                .inset_0()
                .track_focus(&focus)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_pane_picker(true, window, cx);
                    }),
                )
                .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, window, cx| {
                    if matches!(
                        ev.keystroke.key.as_str(),
                        "escape" | "enter" | "delete" | "up" | "down" | "home" | "end"
                    ) {
                        cx.stop_propagation();
                        this.picker_key(ev.keystroke.key.as_str(), window, cx);
                    }
                }))
                .child(card)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn background_picker_preserves_activation_and_tracks_identity_after_reorder(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::view::quiet_test_pane;
        use crate::ui::pane::Pane;
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        let (target, wanted, _other_stream) = app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[1].pane.first_leaf().unwrap();
            let (other, stream) = quiet_test_pane(920, window, cx);
            let wanted = PaneSlot::Ready(other);
            app.tabs[1].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.37,
                Pane::leaf(first.clone()),
                Pane::leaf(wanted.clone()),
            );
            let target = app.tabs[1].tree_id.get();
            let anchor = Rc::new(Cell::new(Some(Bounds {
                origin: gpui::point(px(20.), px(40.)),
                size: gpui::size(px(32.), px(22.)),
            })));
            app.open_pane_picker(target, anchor, cx.focus_handle(), window, cx);
            assert_eq!(app.active, 0, "opening a background list is not activation");
            assert_eq!(
                app.tabs[1].focus_target().unwrap().entity_id(),
                first.entity_id()
            );
            app.tabs.swap(0, 1);
            app.active = 1;
            (target, wanted, stream)
        });
        app.update_in(&mut vcx, |app, window, cx| {
            assert_eq!(app.pane_picker.as_ref().unwrap().tab, target);
            app.picker_key("end", window, cx);
            assert_eq!(
                app.pane_picker.as_ref().unwrap().selected,
                Some(wanted.entity_id())
            );
            app.picker_key("enter", window, cx);
            assert!(app.pane_picker.is_none());
            assert_eq!(app.active, 0);
            assert_eq!(
                app.tabs[0].focus_target().unwrap().entity_id(),
                wanted.entity_id()
            );
            assert!(wanted.contains_focused(window, cx));
        });
    }

    #[gpui::test]
    fn picker_stale_leaf_is_not_retargeted_and_escape_restores_trigger(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::terminal::view::quiet_test_pane;
        use crate::ui::pane::Pane;
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        let _other_stream = app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[0].pane.first_leaf().unwrap();
            let (other, stream) = quiet_test_pane(921, window, cx);
            let other = PaneSlot::Ready(other);
            app.tabs[0].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                Pane::leaf(first.clone()),
                Pane::leaf(other.clone()),
            );
            let tab = app.tabs[0].tree_id.get();
            let trigger = cx.focus_handle();
            app.open_pane_picker(tab, Rc::new(Cell::new(None)), trigger.clone(), window, cx);
            app.tabs[0].pane.close_leaf(other.entity_id());
            app.choose_picker_pane(tab, other.entity_id(), window, cx);
            assert!(
                app.pane_picker.is_some(),
                "a stale selection must not resolve to another pane"
            );
            app.tabs[0].pane.split_leaf(
                first.entity_id(),
                gpui::Axis::Horizontal,
                false,
                other.clone(),
            );
            app.picker_key("escape", window, cx);
            assert!(app.pane_picker.is_none());
            assert!(trigger.is_focused(window));
            stream
        });
    }

    #[gpui::test]
    fn direct_close_keeps_keyboard_in_the_picker(cx: &mut gpui::TestAppContext) {
        use crate::ui::pane::Pane;
        use crate::ui::pending_pane::{PendingPane, PendingSpawn};
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        let (trigger, remaining) = app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[0].pane.first_leaf().unwrap();
            let mut pending = || {
                PaneSlot::Connecting(cx.new(|cx| {
                    PendingPane::new(
                        "test",
                        PendingSpawn {
                            workspace: None,
                            working_directory: None,
                            restore_pane: None,
                            shell: None,
                            agent: None,
                            agent_session_id: None,
                            agent_launch_argv: None,
                            owner: None,
                            font_size: 13.,
                        },
                        cx,
                    )
                }))
            };
            let closing = pending();
            let remaining = pending();
            app.tabs[0].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                Pane::leaf(first),
                Pane::split_node(
                    gpui::Axis::Vertical,
                    0.5,
                    Pane::leaf(closing),
                    Pane::leaf(remaining.clone()),
                ),
            );
            let trigger = cx.focus_handle();
            let tab = app.tabs[0].tree_id.get();
            app.open_pane_picker(
                tab,
                Rc::new(Cell::new(Some(Bounds {
                    origin: gpui::point(px(20.), px(40.)),
                    size: gpui::size(px(32.), px(22.)),
                }))),
                trigger.clone(),
                window,
                cx,
            );
            app.picker_key("down", window, cx);
            app.picker_key("delete", window, cx);
            assert_eq!(app.tabs[0].pane.leaves().len(), 2);
            let picker = app
                .pane_picker
                .as_ref()
                .expect("the remaining list stays open");
            assert!(
                picker.focus.is_focused(window),
                "direct close must not send keys to the terminal"
            );
            assert!(
                app.tabs[0]
                    .pane
                    .leaves()
                    .iter()
                    .any(|slot| Some(slot.entity_id()) == picker.selected)
            );
            (trigger, remaining.entity_id())
        });
        vcx.run_until_parked();
        vcx.simulate_keystrokes("end");
        app.update(&mut vcx, |app, _| {
            assert_eq!(app.pane_picker.as_ref().unwrap().selected, Some(remaining))
        });
        vcx.simulate_keystrokes("escape");
        app.update_in(&mut vcx, |app, window, _| {
            assert!(app.pane_picker.is_none());
            assert!(trigger.is_focused(window));
        });
    }

    fn pending_for_test(cx: &mut Context<Tty7App>, machine: String, failed: bool) -> PaneSlot {
        use crate::ui::pending_pane::{PendingPane, PendingSpawn};
        PaneSlot::Connecting(cx.new(|cx| {
            let mut pending = PendingPane::new(
                machine,
                PendingSpawn {
                    workspace: None,
                    working_directory: None,
                    restore_pane: None,
                    shell: None,
                    agent: None,
                    agent_session_id: None,
                    agent_launch_argv: None,
                    owner: None,
                    font_size: 13.,
                },
                cx,
            );
            if failed {
                pending.fail("connection failed: ".repeat(30), cx);
            }
            pending
        }))
    }

    #[gpui::test]
    fn split_trigger_preserves_row_height_at_all_sidebar_sizes(cx: &mut gpui::TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use crate::ui::pane::Pane;
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        for font_size in [12., 16., 24.] {
            let first = app.update_in(&mut vcx, |app, _, cx| {
                cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
                cx.global_mut::<Config>().sidebar_font_size = font_size;
                let first = app.tabs[0].pane.first_leaf().unwrap();
                app.tabs[0].pane = Pane::leaf(first.clone());
                cx.notify();
                first
            });
            vcx.run_until_parked();
            let single = vcx.debug_bounds("sidebar-row-0").unwrap();
            let tab = app.update_in(&mut vcx, |app, _, cx| {
                let pending = pending_for_test(cx, "test".into(), false);
                app.tabs[0].pane = Pane::split_node(
                    gpui::Axis::Horizontal,
                    0.5,
                    Pane::leaf(first),
                    Pane::leaf(pending),
                );
                cx.notify();
                app.tabs[0].tree_id.get()
            });
            vcx.run_until_parked();
            let multi = vcx.debug_bounds("sidebar-row-0").unwrap();
            let other = vcx.debug_bounds("sidebar-row-1").unwrap();
            let trigger = vcx
                .debug_bounds(format!("pane-trigger-{tab}").leak())
                .unwrap();
            assert_eq!(multi.size.height, single.size.height, "font={font_size}");
            assert_eq!(multi.size.height, other.size.height, "font={font_size}");
            assert!(trigger.top() >= multi.top() + px(4.));
            assert!(trigger.bottom() <= multi.bottom() - px(4.));
        }
    }

    /// The approved Rex layout: three panes wear three nested cards, each
    /// smaller by 2px and starting 6px further right, so the slivers' right
    /// edges fill the 28px slot and the whole stack is 24px tall.
    #[gpui::test]
    fn the_stack_nests_its_cards_into_the_icon_slot(cx: &mut gpui::TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use crate::ui::pane::Pane;
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
        });
        let tab = app.update_in(&mut vcx, |app, _, cx| {
            let first = app.tabs[0].pane.first_leaf().unwrap();
            let mut tree = Pane::leaf(first);
            for n in 0..2 {
                tree = Pane::split_node(
                    gpui::Axis::Horizontal,
                    0.5,
                    tree,
                    Pane::leaf(pending_for_test(cx, format!("test-{n}"), false)),
                );
            }
            app.tabs[0].pane = tree;
            cx.notify();
            app.tabs[0].tree_id.get()
        });
        vcx.run_until_parked();
        let slot = vcx
            .debug_bounds(format!("pane-trigger-{tab}").leak())
            .unwrap();
        let mut card = |k: usize| {
            vcx.debug_bounds(format!("stack-card-{tab}-{k}").leak())
                .unwrap()
        };
        assert_eq!(slot.size.width, px(28.));
        assert_eq!(slot.size.height, px(24.));
        let front = card(0);
        assert_eq!(front.size, gpui::size(px(20.), px(20.)));
        assert_eq!(front.left(), slot.left());
        assert_eq!(front.top(), slot.top() + px(2.));
        let one = card(1);
        assert_eq!(one.size, gpui::size(px(18.), px(18.)));
        assert_eq!(one.left(), slot.left() + px(6.));
        assert_eq!(one.top(), slot.top() + px(3.));
        let two = card(2);
        assert_eq!(two.size, gpui::size(px(16.), px(16.)));
        assert_eq!(two.left(), slot.left() + px(12.));
        assert_eq!(two.right(), slot.right());
    }

    #[gpui::test]
    fn split_trigger_badges_only_the_panes_past_the_drawn_layers(cx: &mut gpui::TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use crate::ui::pane::Pane;
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
        });
        // Three cards are drawn; the fourth pane and beyond get a total badge.
        // Both single- and double-digit counts are exercised so the chip keeps
        // its width as the count grows.
        for extra in [1usize, 2, 3, 9] {
            let tab = app.update_in(&mut vcx, |app, _, cx| {
                let first = app.tabs[0].pane.first_leaf().unwrap();
                let mut tree = Pane::leaf(first);
                for n in 0..extra {
                    tree = Pane::split_node(
                        gpui::Axis::Horizontal,
                        0.5,
                        tree,
                        Pane::leaf(pending_for_test(cx, format!("test-{n}"), false)),
                    );
                }
                app.tabs[0].pane = tree;
                cx.notify();
                app.tabs[0].tree_id.get()
            });
            vcx.run_until_parked();
            let trigger = vcx
                .debug_bounds(format!("pane-trigger-{tab}").leak())
                .unwrap();
            let count = vcx.debug_bounds(format!("pane-trigger-count-{tab}").leak());
            if extra < 3 {
                assert!(count.is_none(), "extra={extra}: nothing to count");
                continue;
            }
            let count = count.unwrap();
            assert!(count.size.width > px(0.), "extra={extra}: the count shows");
            assert!(
                count.right() <= trigger.right() + px(8.)
                    && count.bottom() <= trigger.bottom() + px(6.),
                "extra={extra}: count hangs on the trigger's corner"
            );
        }
    }

    #[gpui::test]
    fn long_status_keeps_labels_and_close_buttons_inside_picker(cx: &mut gpui::TestAppContext) {
        use crate::ui::pane::Pane;
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        let (ids, current_id) = app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[0].pane.first_leaf().unwrap();
            let current_id = first.entity_id();
            let connecting = pending_for_test(cx, "long-machine-name-".repeat(30), false);
            let failed = pending_for_test(cx, "failed-machine".into(), true);
            let ids = [connecting.entity_id(), failed.entity_id()];
            app.tabs[0].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                Pane::leaf(first),
                Pane::split_node(
                    gpui::Axis::Vertical,
                    0.5,
                    Pane::leaf(connecting),
                    Pane::leaf(failed),
                ),
            );
            let tab = app.tabs[0].tree_id.get();
            app.open_pane_picker(
                tab,
                Rc::new(Cell::new(Some(Bounds {
                    origin: gpui::point(px(20.), px(40.)),
                    size: gpui::size(px(32.), px(22.)),
                }))),
                cx.focus_handle(),
                window,
                cx,
            );
            (ids, current_id)
        });
        vcx.run_until_parked();
        // The demo's popover is 200px wide with 28px rows, and it stays that
        // size however many panes and however long their statuses are.
        let popover = vcx.debug_bounds("pane-picker-popover").unwrap();
        assert_eq!(popover.size.width, px(200.));
        for id in ids {
            let row = vcx
                .debug_bounds(format!("picker-pane-{}", id.as_u64()).leak())
                .unwrap();
            assert_eq!(row.size.height, px(28.));
            let label = vcx
                .debug_bounds(format!("picker-label-{}", id.as_u64()).leak())
                .unwrap();
            let status = vcx
                .debug_bounds(format!("picker-status-{}", id.as_u64()).leak())
                .unwrap();
            let close = vcx
                .debug_bounds(format!("picker-close-{}", id.as_u64()).leak())
                .unwrap();
            assert!(label.size.width >= px(24.), "label: {label:?}");
            assert!(status.size.width <= px(120.), "status: {status:?}");
            assert!(label.right() <= status.left());
            assert!(status.right() <= close.left());
            assert_eq!(close.size.width, px(24.));
            assert!(
                close.right() <= row.right() - px(6.),
                "close: {close:?}, row: {row:?}"
            );
        }
        // The row in hand carries the current mark, and its name keeps a stub
        // even with the mark, a long status and the close button beside it.
        let current_label = vcx
            .debug_bounds(format!("picker-label-{}", current_id.as_u64()).leak())
            .unwrap();
        assert!(
            current_label.size.width >= px(24.),
            "label: {current_label:?}"
        );
        assert!(
            vcx.debug_bounds(format!("picker-current-{}", current_id.as_u64()).leak())
                .is_some(),
            "the current pane is marked"
        );
        for id in ids {
            assert!(
                vcx.debug_bounds(format!("picker-current-{}", id.as_u64()).leak())
                    .is_none(),
                "only the pane in hand is marked current"
            );
        }
    }
}
