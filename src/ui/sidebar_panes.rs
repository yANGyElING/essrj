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
    sidebar_motion::{MOVE_MS, TRAVEL_MS, sticky},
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
    /// The row under the pointer. The icon's ring is a painted path, so it
    /// cannot read the row's hover group; the row reports itself here and the
    /// next frame is drawn with the lit surface.
    hovered: Rc<Cell<Option<EntityId>>>,
}

struct Trigger {
    anchor: Rc<Cell<Option<Bounds<Pixels>>>>,
    focus: FocusHandle,
    /// Whether the pointer is over the stack, and the fan each card was at
    /// when that last changed: the cards travel from there, so a pointer that
    /// leaves halfway does not snap them shut first.
    hovered: bool,
    fan_from: Vec<f32>,
    fan_at: Option<Instant>,
}

impl Trigger {
    /// How far open each drawn card's fan is, 0 to 1, and whether any is
    /// still travelling.
    ///
    /// The cards share a target and a clock, but not a duration: a card deeper
    /// in the stack keeps travelling after the one in front has settled. That
    /// trailing settle is what makes the group read as a stack of cards being
    /// gathered by hand rather than three marks interpolating in lockstep.
    fn fans(&self, cards: usize) -> (Vec<f32>, bool) {
        let target = if self.hovered { 1. } else { 0. };
        let Some(at) = self.fan_at else {
            return (vec![target; cards], false);
        };
        let elapsed = at.elapsed().as_secs_f32() * 1000.;
        let mut travelling = false;
        let fans = (0..cards)
            .map(|index| {
                let from = self.fan_from.get(index).copied().unwrap_or(target);
                if !fan_settled(elapsed, index) {
                    travelling = true;
                }
                fan_progress(elapsed, index, from, target)
            })
            .collect();
        (fans, travelling)
    }
}

/// One card's fan, `elapsed_ms` after the hover changed.
///
/// Every card runs the same [`sticky`] curve over [`STACK_FAN_MS`]; card
/// `index` merely starts `STACK_FAN_TAIL_MS` later per layer, so the front
/// settles first and the slivers behind finish on the next beats.
fn fan_progress(elapsed_ms: f32, index: usize, from: f32, target: f32) -> f32 {
    let t = (elapsed_ms - index as f32 * STACK_FAN_TAIL_MS) / STACK_FAN_MS;
    if t <= 0. {
        return from;
    }
    if t >= 1. {
        return target;
    }
    from + (target - from) * sticky(t)
}

/// Whether card `index` has finished its travel.
fn fan_settled(elapsed_ms: f32, index: usize) -> bool {
    elapsed_ms - index as f32 * STACK_FAN_TAIL_MS >= STACK_FAN_MS
}

/// Where each card sits while a promotion is in flight. Cards are keyed by
/// leaf, so the pane that was picked travels from the rank it held to the
/// front instead of the stack simply re-dealing its marks.
#[derive(Default)]
struct RankTravel {
    /// Where every card was when the current move began.
    start: Vec<(EntityId, f32)>,
    /// The order the move heads for, front first.
    goal: Vec<EntityId>,
    /// When it began; `None` once every card has landed.
    at: Option<Instant>,
}

impl RankTravel {
    /// The rank each pane is drawn at, and whether any card is still moving.
    fn ranks(&mut self, leaves: &[EntityId]) -> (Vec<f32>, bool) {
        if self.goal != leaves {
            // A new order: start from wherever the cards are drawn now. That
            // is what makes a re-target mid-flight continue from the current
            // position instead of jumping back to the old start. The clock is
            // set here and nowhere else — resetting it on every frame is what
            // used to make the move crawl and depend on the frame rate.
            let from = self.drawn(leaves);
            self.start = leaves.iter().copied().zip(from.iter().copied()).collect();
            self.goal = leaves.to_vec();
            let already = from
                .iter()
                .enumerate()
                .all(|(i, rank)| (rank - i as f32).abs() < 0.001);
            self.at = (!already).then(Instant::now);
        }
        let t = self
            .at
            .map(|at| at.elapsed().as_secs_f32() * 1000. / STACK_MOVE_MS)
            .unwrap_or(1.);
        let eased = sticky(t.min(1.));
        let ranks = leaves
            .iter()
            .enumerate()
            .map(|(i, leaf)| {
                let from = self.rank_of(*leaf).unwrap_or(i as f32);
                from + (i as f32 - from) * eased
            })
            .collect();
        if t >= 1. {
            self.land(leaves);
        }
        (ranks, t < 1.)
    }

    /// Land every card where it belongs, without animating. Called on every
    /// frame when motion is off, so it returns at once once it has landed.
    fn land(&mut self, leaves: &[EntityId]) {
        if self.at.is_none() && self.goal == leaves {
            return;
        }
        self.start = leaves
            .iter()
            .enumerate()
            .map(|(i, leaf)| (*leaf, i as f32))
            .collect();
        self.goal = leaves.to_vec();
        self.at = None;
    }

    /// Where every card is drawn right now, in the order of `leaves`.
    fn drawn(&self, leaves: &[EntityId]) -> Vec<f32> {
        let eased = self
            .at
            .map(|at| sticky((at.elapsed().as_secs_f32() * 1000. / STACK_MOVE_MS).min(1.)));
        leaves
            .iter()
            .enumerate()
            .map(|(i, leaf)| {
                let from = self.rank_of(*leaf).unwrap_or(i as f32);
                match eased {
                    // Still heading for the order that was set when the move
                    // began, not whatever is being asked for now.
                    Some(e) => {
                        let to = self
                            .goal
                            .iter()
                            .position(|goal| goal == leaf)
                            .map(|at| at as f32)
                            .unwrap_or(i as f32);
                        from + (to - from) * e
                    }
                    None => from,
                }
            })
            .collect()
    }

    fn rank_of(&self, leaf: EntityId) -> Option<f32> {
        self.start
            .iter()
            .find(|(started, _)| *started == leaf)
            .map(|(_, rank)| *rank)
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
/// The fan's travel time: the same MOVE beat as every other sidebar structure.
const STACK_FAN_MS: f32 = MOVE_MS as f32;
/// How much later each card behind the front one starts its travel, so the
/// cards settle in sequence (300 / 340 / 380ms over three layers) instead of
/// stopping together. One step is about a tenth of the travel: enough to feel
/// as a trailing hand of cards, short enough that the stack never looks slow.
const STACK_FAN_TAIL_MS: f32 = 40.;
/// Cards drawn at most; past that a badge carries the count.
const STACK_LAYERS: usize = 3;
/// A card's corner radius, as a share of its side.
const STACK_RADIUS: f32 = 0.27;
/// How far the front card leans, in degrees. Only a split row leans: one card
/// is the row's own icon and stays upright, so a session that gains a pane is
/// the only thing that gains the tilt.
const STACK_TILT: f32 = 4.;
/// How long a promoted card takes to reach the front: the TRAVEL beat, shared
/// with the selection pill's cross-row move.
const STACK_MOVE_MS: f32 = TRAVEL_MS as f32;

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
    /// The pane this face draws, so a card can name the pane it activates.
    pub(crate) leaf: EntityId,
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
/// the last one's right edge lands on the slot's. `k` is fractional while a
/// card travels between ranks.
fn card_metrics(k: f32, fan: f32) -> (f32, f32) {
    (
        STACK_TILE - k * STACK_SHRINK,
        k * (STACK_STEP + STACK_SHRINK + STACK_FAN * fan),
    )
}

/// How far the card at rank `k` leans, in degrees, with the fan open by `fan`.
/// The front card leans back from the stack, the two behind it lean the other
/// way and further, so the group reads as a hand of cards rather than a
/// symmetric fan. Hovering deepens the lean along the same lanes.
fn card_tilt(k: f32, fan: f32) -> f32 {
    let lane = |still: f32, open: f32| (still + (open - still) * fan) * STACK_TILT;
    let front = -lane(1., 1.5);
    let second = lane(0.75, 1.6);
    let third = lane(2., 3.1);
    if k <= 0. {
        front
    } else if k <= 1. {
        front + (second - front) * k
    } else {
        second + (third - second) * (k - 1.)
    }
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
        // The chevron's size and its left bias are laid out in
        // `icons/tty7-terminal-card.svg`, in the card's own square, so `mark`
        // and `nudge` stay neutral — `stack_card` does not read them for a
        // shell, and changing them here would do nothing.
        return CardPaint {
            field: 0x17171A,
            ink: 0xECEAE4,
            mark: 1.,
            nudge: (0., 0.),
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

/// Adds a rounded rectangle, turned by `turn` radians around its centre, to
/// `path`. Every point — corners and Bézier controls alike — is rotated by
/// hand: a path transform's composition order is one more thing to get wrong,
/// and this is the only shape the stack paints.
fn add_rounded_rect(
    path: &mut gpui::PathBuilder,
    bounds: Bounds<Pixels>,
    radius: Pixels,
    turn: f32,
) {
    let center = bounds.center();
    let (sin, cos) = turn.sin_cos();
    let turn_point = |x: f32, y: f32| {
        let (dx, dy) = (x - center.x.as_f32(), y - center.y.as_f32());
        gpui::point(
            px(center.x.as_f32() + dx * cos - dy * sin),
            px(center.y.as_f32() + dx * sin + dy * cos),
        )
    };
    let (l, t, r, b) = (
        bounds.left().as_f32(),
        bounds.top().as_f32(),
        bounds.right().as_f32(),
        bounds.bottom().as_f32(),
    );
    let rad = radius.as_f32().min((r - l) / 2.).min((b - t) / 2.).max(0.);
    // The cubic that stands in for a quarter circle.
    let k = 0.552_284_8 * rad;
    path.move_to(turn_point(l + rad, t));
    path.line_to(turn_point(r - rad, t));
    path.cubic_bezier_to(
        turn_point(r, t + rad),
        turn_point(r - rad + k, t),
        turn_point(r, t + rad - k),
    );
    path.line_to(turn_point(r, b - rad));
    path.cubic_bezier_to(
        turn_point(r - rad, b),
        turn_point(r, b - rad + k),
        turn_point(r - rad + k, b),
    );
    path.line_to(turn_point(l + rad, b));
    path.cubic_bezier_to(
        turn_point(l, b - rad),
        turn_point(l + rad - k, b),
        turn_point(l, b - rad + k),
    );
    path.line_to(turn_point(l, t + rad));
    path.cubic_bezier_to(
        turn_point(l + rad, t),
        turn_point(l, t + rad - k),
        turn_point(l + rad - k, t),
    );
    path.close();
}

fn rounded_rect(bounds: Bounds<Pixels>, radius: Pixels, turn: f32) -> Option<gpui::Path<Pixels>> {
    let mut path = gpui::PathBuilder::fill();
    add_rounded_rect(&mut path, bounds, radius, turn);
    path.build().ok()
}

fn rounded_rect_stroke(
    bounds: Bounds<Pixels>,
    radius: Pixels,
    turn: f32,
    width: Pixels,
) -> Option<gpui::Path<Pixels>> {
    let mut path = gpui::PathBuilder::stroke(width);
    add_rounded_rect(&mut path, bounds, radius, turn);
    path.build().ok()
}

/// One card of the stack, `left` px into the stack's box and centred on its
/// height, leaning `tilt` degrees, wearing the ring that cuts it out of
/// whatever it overlaps.
///
/// Ring, field and hairline are one vector drawing, all turned together. An
/// axis-aligned ring under a turned card left a crescent of the wrong surface
/// at every corner, and a sprite drawn at a fractional travelling size landed
/// on half pixels; both made the stack look cut up. The mark stays a sprite:
/// it is a glyph with its own optical nudge, and it shares the same centre.
fn stack_card(
    id: SharedString,
    agent: Option<CLIAgent>,
    size: f32,
    left: f32,
    tilt: f32,
    opacity: f32,
    surface: &StackSurface,
) -> gpui::Stateful<gpui::Div> {
    let paint = card_paint(agent);
    let turn = tilt.to_radians();
    let fill = surface.fill;
    let edge = card_edge(paint.field, surface.dark);
    let plate_radius = size * STACK_RADIUS;
    let mark = match agent {
        Some(agent) => Icon::empty()
            .path(agent.icon_path())
            .absolute()
            .left(px(1.))
            .top(px(1.))
            .size(px(size))
            .text_color(gpui::rgb(paint.ink))
            // The mark keeps its own side inside the card: scale it around
            // the card's centre, then apply the mark's optical nudge.
            .transform(
                gpui::Transformation::rotate(gpui::radians(turn))
                    .with_scaling(gpui::size(paint.mark, paint.mark))
                    .with_translation(gpui::point(
                        px(size * paint.nudge.0),
                        px(size * paint.nudge.1),
                    )),
            ),
        // The terminal's chevron is already drawn in the card's square.
        None => Icon::empty()
            .path("icons/tty7-terminal-card.svg")
            .absolute()
            .left(px(1.))
            .top(px(1.))
            .size(px(size))
            .text_color(gpui::rgb(paint.ink))
            .transform(gpui::Transformation::rotate(gpui::radians(turn))),
    };
    div()
        .id(id.clone())
        .when(cfg!(test), {
            let id = id.clone();
            move |d| d.debug_selector(move || id.to_string())
        })
        .absolute()
        .left(px(left - 1.))
        .top(px((STACK_HEIGHT - size) / 2. - 1.))
        .size(px(size + 2.))
        .opacity(opacity)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    // The ring: the plate's box grown by one pixel, so it is
                    // cut out of the row. The plate covers all but that pixel.
                    if let Some(path) = rounded_rect(bounds, px(plate_radius + 1.), turn) {
                        window.paint_path(path, gpui::rgb(fill));
                    }
                    let plate = bounds.inset(px(1.));
                    if let Some(path) = rounded_rect(plate, px(plate_radius), turn) {
                        window.paint_path(path, gpui::rgb(paint.field));
                    }
                    // Half a pixel inside the plate, one pixel wide: the
                    // hairline sits on the card, not around it.
                    if let Some(edge) = edge
                        && let Some(path) = rounded_rect_stroke(
                            bounds.inset(px(1.5)),
                            px((plate_radius - 0.5).max(0.)),
                            turn,
                            px(1.),
                        )
                    {
                        window.paint_path(path, gpui::rgb(edge));
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(mark)
}

/// The total-count badge past [`STACK_LAYERS`]: a chip on the stack's
/// bottom-right corner, ringed in the row's surface like the cards.
fn picker_pane_icon(
    id: EntityId,
    slot: &PaneSlot,
    selected: bool,
    hovered: bool,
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
        fill: if selected || hovered { lit } else { fill },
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
            // One card, so it stands upright.
            0.,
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
        // The cards behind the front one take clicks, so the badge has to
        // take them first: without a hitbox of its own a click on the count
        // falls through to whichever card it covers and promotes that pane.
        // Doing nothing here lets the click bubble to the stack, which opens
        // the pane list — exactly what the count means.
        .on_click(|_, _, _| {})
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
                    leaf: slot.entity_id(),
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
    ///
    /// `fans` holds one opening amount per card, indexed like `panes`; cards
    /// travel on their own clocks, so the slivers behind can still be
    /// settling while the front card is done.
    fn stack_body(
        &self,
        tab: TabId,
        panes: &[PaneFace],
        ranks: &[f32],
        surface: &StackSurface,
        fans: &[f32],
        lean: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut stack = div()
            .relative()
            .flex_none()
            .flex_shrink_0()
            .w(px(STACK_SLOT))
            .h(px(STACK_HEIGHT));
        // Back to front, so the pane in hand paints last and on top. Every
        // pane keeps a card of its own, keyed by its leaf: that is what lets
        // a promoted card travel instead of two marks swapping places.
        let mut order: Vec<usize> = (0..panes.len()).collect();
        order.sort_by(|a, b| ranks[*b].total_cmp(&ranks[*a]));
        for i in order {
            let k = ranks[i];
            // This card's own fan: the cards settle in sequence, so the depth
            // of the card, not one shared clock, decides how open it is.
            let fan = fans.get(i).copied().unwrap_or(0.);
            // A travelling card's side is fractional between the two ranks it
            // crosses. Snap the side so the plate and its ring land on whole
            // pixels; left stays continuous, so the card still slides.
            let (size, left) = card_metrics(k, fan);
            let size = size.round();
            // Three cards are fully opaque, as the approved stack draws them;
            // a fourth fades out as it recedes and is then not drawn at all.
            let (tilt, opacity) = match lean {
                true => (card_tilt(k, fan), (STACK_LAYERS as f32 - k).clamp(0., 1.)),
                false => (0., 1.),
            };
            // Past the third card nothing is left to see; the badge beside
            // the stack carries the count instead.
            if opacity <= 0. {
                continue;
            }
            let leaf = panes[i].leaf;
            let card = stack_card(
                SharedString::from(format!("stack-card-{tab}-{}", leaf.as_u64())),
                panes[i].agent,
                size,
                left,
                tilt,
                opacity,
                surface,
            );
            // Only a card behind the front one can be promoted, and a card
            // pushed past the stack is a sliver nobody can see, so neither
            // takes a click. The front card lets the click through to the
            // stack, which opens the pane list.
            stack = stack.child(match opacity > 0.5 && k > 0.5 {
                true => card
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Picking a card in the stack picks that pane, the
                        // way picking it in the list does. The click stops
                        // before the row's mouse-up: let the press go here.
                        this.sidebar_row_motion.set_pressed(tab, false);
                        window.refresh();
                        cx.stop_propagation();
                        this.choose_picker_pane(tab, leaf, window, cx);
                    })),
                false => card,
            });
        }
        let badged = panes.len() > STACK_LAYERS;
        if badged {
            stack = stack.child(count_badge(tab, panes.len(), surface));
        }
        // The front pane's connection dot, on the front card's corner where
        // the plain avatar kept it. The total badge owns that corner once
        // there is one; two marks would sit on top of each other. While a
        // promoted card travels, `panes` is already in the new order but the
        // card at the front is still the old one, so take the pane whose card
        // is drawn there rather than `panes[0]`.
        let front = panes
            .iter()
            .zip(ranks)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(pane, _)| pane);
        if let Some(rgb) = front.and_then(|p| p.ssh).filter(|_| !badged) {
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
            // A row that loses its split mid-promotion must forget the move
            // it was in: otherwise the next split interpolates the surviving
            // card from a stale rank and it jumps before it travels.
            let leaves: Vec<EntityId> = panes.iter().map(|pane| pane.leaf).collect();
            window
                .use_keyed_state(
                    SharedString::from(format!("stack-ranks-{tab}")),
                    cx,
                    |_, _| RankTravel::default(),
                )
                .update(cx, |travel, _| travel.land(&leaves));
            let tip = panes
                .first()
                .map(PaneFace::tip)
                .unwrap_or_else(|| t(L10nKey::PanePickerTitle).to_string());
            return self
                .stack_body(tab, panes, &[0.], surface, &[], false, cx)
                .id(SharedString::from(format!("pane-stack-{tab}")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .into_any_element();
        }
        let trigger_id = SharedString::from(format!("pane-trigger-{tab}"));
        let state = window.use_keyed_state(trigger_id.clone(), cx, |_, cx| Trigger {
            anchor: Rc::new(Cell::new(None)),
            focus: cx.focus_handle(),
            hovered: false,
            fan_from: Vec::new(),
            fan_at: None,
        });
        let (fans, travelling) = match motion {
            // Respect reduced motion, but keep the affordance: open/close the
            // fan instantly rather than disabling it.
            true => state.read(cx).fans(panes.len()),
            false => (
                vec![if state.read(cx).hovered { 1. } else { 0. }; panes.len()],
                false,
            ),
        };
        // Where each card sits this frame: a pane picked in the stack travels
        // from the rank it held to the front over `STACK_MOVE_MS`.
        let leaves: Vec<EntityId> = panes.iter().map(|pane| pane.leaf).collect();
        let ranks_state = window.use_keyed_state(
            SharedString::from(format!("stack-ranks-{tab}")),
            cx,
            |_, _| RankTravel::default(),
        );
        let (ranks, moving) = match motion {
            true => ranks_state.update(cx, |travel, _| travel.ranks(&leaves)),
            // Without motion the cards land where they belong, and the next
            // move starts from there rather than replaying this one.
            false => {
                ranks_state.update(cx, |travel, _| travel.land(&leaves));
                ((0..leaves.len()).map(|i| i as f32).collect(), false)
            }
        };
        if travelling || moving {
            window.request_animation_frame();
        }
        let anchor = state.read(cx).anchor.clone();
        let focus = state.read(cx).focus.clone();
        let click_anchor = anchor.clone();
        let click_focus = focus.clone();
        let hover_state = state.clone();
        let fan_cards = panes.len();
        let tip = format!(
            "{}: {}",
            t(L10nKey::PanePickerTitle),
            panes
                .iter()
                .map(PaneFace::tip)
                .collect::<Vec<_>>()
                .join(" · ")
        );
        self.stack_body(tab, panes, &ranks, surface, &fans, true, cx)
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
                    // Each card leaves from where it is drawn right now: the
                    // deeper ones may still be settling, and they must not
                    // jump back to a shared start.
                    let (fans, _) = trigger.fans(fan_cards);
                    trigger.fan_from = fans;
                    trigger.fan_at = Some(Instant::now());
                    trigger.hovered = now;
                    cx.notify();
                });
                window.refresh();
            })
            // The stack is not the row's drag handle: stop the press here so
            // the row's `on_drag` never arms, but answer it on the row's
            // behalf first, so the press layer lights up under the finger.
            .on_mouse_down(MouseButton::Left, {
                let motion = self.sidebar_row_motion.clone();
                move |_, window, cx| {
                    motion.set_pressed(tab, true);
                    window.refresh();
                    cx.stop_propagation();
                }
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                // The press was answered on mouse-down; this click stops the
                // event before the row can release it.
                this.sidebar_row_motion.set_pressed(tab, false);
                window.refresh();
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
            hovered: Rc::new(Cell::new(None)),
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
        let hovered_cell = picker.hovered.clone();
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
                    .on_hover({
                        let hovered = hovered_cell.clone();
                        move |is_hovered, window, _| {
                            if *is_hovered {
                                hovered.set(Some(id));
                            } else if hovered.get() == Some(id) {
                                // A leave that arrives after the next row's
                                // enter must not clear that row's ring.
                                hovered.set(None);
                            } else {
                                return;
                            }
                            window.refresh();
                        }
                    })
                    .child(picker_pane_icon(
                        id,
                        slot,
                        selected == Some(id),
                        hovered_cell.get() == Some(id),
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
        let (tab, order) = app.update_in(&mut vcx, |app, window, cx| {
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
            // The stack draws the pane in hand first; card ids are keyed by
            // leaf, so the test asks for the same order the stack will.
            let order = app
                .tab_pane_faces(0, window, cx)
                .into_iter()
                .map(|face| face.leaf)
                .collect::<Vec<_>>();
            (app.tabs[0].tree_id.get(), order)
        });
        vcx.run_until_parked();
        let slot = vcx
            .debug_bounds(format!("pane-trigger-{tab}").leak())
            .unwrap();
        // A card's box is its plate plus the 1px ring that cuts it out.
        let mut card = |k: usize| {
            vcx.debug_bounds(format!("stack-card-{tab}-{}", order[k].as_u64()).leak())
                .unwrap()
        };
        assert_eq!(slot.size.width, px(28.));
        assert_eq!(slot.size.height, px(24.));
        let front = card(0);
        assert_eq!(front.size, gpui::size(px(22.), px(22.)));
        assert_eq!(front.left(), slot.left() - px(1.));
        assert_eq!(front.top(), slot.top() + px(1.));
        let one = card(1);
        assert_eq!(one.size, gpui::size(px(20.), px(20.)));
        assert_eq!(one.left(), slot.left() + px(5.));
        assert_eq!(one.top(), slot.top() + px(2.));
        let two = card(2);
        assert_eq!(two.size, gpui::size(px(18.), px(18.)));
        assert_eq!(two.left(), slot.left() + px(11.));
        assert_eq!(two.right(), slot.right() + px(1.));
    }

    /// The stack is a pane switcher: picking a sliver puts that pane in hand,
    /// and the card it wears travels to the front.
    #[gpui::test]
    fn clicking_a_card_behind_the_front_promotes_that_pane(cx: &mut gpui::TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use crate::ui::pane::Pane;
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        app.update_in(&mut vcx, |_, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
        });
        let (tab, order) = app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[0].pane.first_leaf().unwrap();
            let mut tree = Pane::leaf(first);
            for n in 0..2 {
                tree = Pane::split_node(
                    gpui::Axis::Horizontal,
                    0.5,
                    tree,
                    Pane::leaf(pending_for_test(cx, format!("pick-{n}"), false)),
                );
            }
            app.tabs[0].pane = tree;
            cx.notify();
            let order = app
                .tab_pane_faces(0, window, cx)
                .into_iter()
                .map(|face| face.leaf)
                .collect::<Vec<_>>();
            (app.tabs[0].tree_id.get(), order)
        });
        vcx.run_until_parked();
        let back = vcx
            .debug_bounds(format!("stack-card-{tab}-{}", order[2].as_u64()).leak())
            .unwrap();
        // Its right edge is the part that no card in front of it covers.
        vcx.simulate_click(
            gpui::point(back.right() - px(2.), back.center().y),
            gpui::Modifiers::none(),
        );
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, window, cx| {
            let front = app.tab_pane_faces(0, window, cx).first().map(|f| f.leaf);
            assert_eq!(front, Some(order[2]), "the picked pane takes the screen");
            assert!(
                app.pane_picker.is_none(),
                "a card behind the front promotes, it does not open the list"
            );
        });
        // The stack answers the press on mouse-down and stops the click before
        // the row's own mouse-up listener can run, so the click itself has to
        // let the press go: otherwise the row would stay squished forever.
        std::thread::sleep(std::time::Duration::from_millis(
            crate::ui::sidebar_motion::PRESS_MS + 20,
        ));
        app.update(&mut vcx, |app, _| {
            assert!(
                app.sidebar_row_motion.press(tab).is_none(),
                "the row springs back after a click on its pane stack"
            );
        });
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

    /// The card's ring, field and hairline are one vector drawing; it has to
    /// turn around the card's own centre, not around the window's origin.
    #[test]
    fn a_turned_rounded_rect_turns_around_its_own_centre() {
        let bounds = Bounds {
            origin: gpui::point(px(10.), px(20.)),
            size: gpui::size(px(20.), px(20.)),
        };
        let path = rounded_rect(bounds, px(0.), std::f32::consts::FRAC_PI_4)
            .expect("a rounded rect tessellates");
        // A 20px square at 45° spans 20√2 in both directions; the path's own
        // bounds say whether every point, controls included, took the turn.
        let side = 20. * 2f32.sqrt();
        assert!(
            (path.bounds.size.width.as_f32() - side).abs() < 0.05,
            "turned side was {}",
            path.bounds.size.width
        );
        assert!(
            (path.bounds.size.height.as_f32() - side).abs() < 0.05,
            "turned side was {}",
            path.bounds.size.height
        );
        assert!((path.bounds.center().x - bounds.center().x).abs() < px(0.05));
        assert!((path.bounds.center().y - bounds.center().y).abs() < px(0.05));
    }

    #[test]
    fn the_front_card_leans_back_and_the_slivers_lean_out() {
        assert_eq!(card_tilt(0., 0.), -STACK_TILT);
        assert_eq!(card_tilt(1., 0.), 0.75 * STACK_TILT);
        assert_eq!(card_tilt(2., 0.), 2. * STACK_TILT);
        // Hovering deepens every lane.
        assert!(card_tilt(0., 1.) < card_tilt(0., 0.));
        assert!(card_tilt(1., 1.) > card_tilt(1., 0.));
        assert!(card_tilt(2., 1.) > card_tilt(2., 0.));
        // A card halfway between ranks reads halfway between the lanes.
        let mid = card_tilt(0.5, 0.);
        assert!(mid > card_tilt(0., 0.) && mid < card_tilt(1., 0.));
    }

    #[test]
    fn the_cards_behind_settle_after_the_front_card() {
        // Every card starts from the fan it is drawn at.
        for index in 0..STACK_LAYERS {
            assert_eq!(fan_progress(0., index, 0., 1.), 0.);
        }
        // Halfway through the front card's travel the slivers behind have had
        // less time of their own, so the stack reads as unfurling in order.
        let half = STACK_FAN_MS / 2.;
        let front = fan_progress(half, 0, 0., 1.);
        let second = fan_progress(half, 1, 0., 1.);
        let third = fan_progress(half, 2, 0., 1.);
        assert!(
            front > second && second > third && third > 0.,
            "the cards open front first: {front} {second} {third}"
        );
        // The front settles on MOVE; each card behind settles one step later.
        assert!(fan_settled(STACK_FAN_MS, 0));
        assert!(!fan_settled(STACK_FAN_MS, 1));
        assert!(!fan_settled(STACK_FAN_MS, 2));
        assert!(fan_settled(STACK_FAN_MS + 2. * STACK_FAN_TAIL_MS, 2));
        // Once every card has had its time, each reads the target exactly.
        let settled = STACK_FAN_MS + 2. * STACK_FAN_TAIL_MS;
        for index in 0..STACK_LAYERS {
            assert_eq!(fan_progress(settled, index, 0., 1.), 1.);
        }
    }

    #[test]
    fn a_reversed_fan_leaves_from_where_each_card_was_drawn() {
        // Leaving halfway through the opening: each card travels back from the
        // fan it actually holds, so nothing snaps shut before it moves.
        let half = STACK_FAN_MS / 2.;
        let from: Vec<f32> = (0..STACK_LAYERS)
            .map(|index| fan_progress(half, index, 0., 1.))
            .collect();
        let back: Vec<f32> = (0..STACK_LAYERS)
            .map(|index| fan_progress(0., index, from[index], 0.))
            .collect();
        assert_eq!(back, from);
    }

    #[test]
    fn a_promoted_card_travels_from_the_rank_it_held() {
        let (a, b, c) = (EntityId::from(11), EntityId::from(12), EntityId::from(13));
        let mut travel = RankTravel::default();
        assert_eq!(travel.ranks(&[a, b, c]), (vec![0., 1., 2.], false));
        // Picking the last pane starts the move from where the cards are.
        let (ranks, moving) = travel.ranks(&[c, a, b]);
        assert!(moving, "a promotion animates");
        // The move starts where the cards already are, so at t≈0 every card
        // still reads its old rank (within a hair of clock skew).
        assert!(
            ranks
                .iter()
                .zip([2., 0., 1.])
                .all(|(rank, want)| (rank - want).abs() < 1e-3),
            "no card jumps before it travels: {ranks:?}"
        );
    }

    #[test]
    fn the_move_clock_is_set_once_per_order() {
        let (a, b, c) = (EntityId::from(21), EntityId::from(22), EntityId::from(23));
        let mut travel = RankTravel::default();
        assert_eq!(travel.ranks(&[a, b, c]), (vec![0., 1., 2.], false));
        let order = [c, a, b];
        let (_, moving) = travel.ranks(&order);
        assert!(moving, "a promotion animates");

        // Pretend a third of the travel has passed, as a frame would.
        travel.at = Some(Instant::now() - std::time::Duration::from_millis(120));
        let clock = travel.at;
        let (ranks, moving) = travel.ranks(&order);
        assert!(moving, "the move is still under way");
        assert!(
            ranks[0] < 1.0,
            "the promoted card has advanced toward the front: {ranks:?}"
        );
        // Drawing the same order again must reuse the clock it started with.
        // Resetting it here is what made the move crawl and vary by frame rate.
        assert_eq!(
            travel.at, clock,
            "the clock restarted while the order still stood"
        );
        let (later, _) = travel.ranks(&order);
        assert!(
            later[0] <= ranks[0] + 1e-3,
            "no card steps backward: {ranks:?} -> {later:?}"
        );
    }

    #[test]
    fn a_new_order_retargets_from_the_cards_as_drawn() {
        let (a, b, c) = (EntityId::from(31), EntityId::from(32), EntityId::from(33));
        let mut travel = RankTravel::default();
        travel.ranks(&[a, b, c]);
        travel.ranks(&[c, a, b]);
        // Two thirds into the first move, pick another order.
        travel.at = Some(Instant::now() - std::time::Duration::from_millis(240));
        let first = [c, a, b];
        let (before, _) = travel.ranks(&first);
        let (after, moving) = travel.ranks(&[b, c, a]);
        assert!(moving, "the retarget animates");
        // `after` is in the new order: b, c, a — where `before` drew them.
        let drawn = [before[2], before[0], before[1]];
        assert!(
            after
                .iter()
                .zip(drawn)
                .all(|(rank, was)| (rank - was).abs() < 1e-2),
            "the retarget continues from where the cards were drawn: {after:?} vs {drawn:?}"
        );
    }
}
