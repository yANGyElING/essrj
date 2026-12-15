//! A transient locator, not a second persistent tab tree.
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    App, Bounds, Context, EntityId, FocusHandle, IntoElement, MouseButton, Pixels, ScrollHandle,
    SharedString, Window, canvas, div, prelude::*, px,
};
use gpui_component::{ActiveTheme as _, Icon, IconName, h_flex, tooltip::Tooltip, v_flex};
use tty7_core::core::machine::TabId;

use crate::core::cli_agent::{AgentStatus, CLIAgent};
use crate::core::subagents::Status;
use crate::ui::{
    app::Tty7App,
    i18n::{L10nKey, t},
    pane::PaneSlot,
    sidebar_motion::{MOVE, MOVE_MS, STATE, StickyValue, TRAVEL_MS},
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
    /// Whether the pointer is over the stack.
    hovered: bool,
    /// One spring per card, indexed by depth. Each runs the same sticky curve
    /// but starts [`STACK_FAN_TAIL_MS`] later per layer, so the front card
    /// settles first and the slivers behind finish on the next beats — the
    /// stack is gathered by hand, not interpolated in lockstep. A card born
    /// while the stack is open starts at the open target, and one that leaves
    /// halfway travels back from where it is drawn.
    fans: Vec<StickyValue>,
}

impl Trigger {
    /// How far open each drawn card's fan is, 0 to 1, and whether any is
    /// still travelling.
    fn fans(&mut self, cards: usize, now: Instant) -> (Vec<f32>, bool) {
        while self.fans.len() < cards {
            let index = self.fans.len();
            self.fans.push(
                StickyValue::new(if self.hovered { 1. } else { 0. })
                    .with_length(Duration::from_millis(STACK_FAN_MS as u64))
                    .with_delay(Duration::from_millis(
                        (index as f32 * STACK_FAN_TAIL_MS) as u64,
                    )),
            );
        }
        let fans = &self.fans[..cards];
        (
            fans.iter().map(|fan| fan.value(now)).collect(),
            fans.iter().any(|fan| fan.travelling(now)),
        )
    }

    /// Point every card at the new fan target, from where it is drawn now.
    fn set_hovered(&mut self, hovered: bool, now: Instant) {
        if self.hovered == hovered {
            return;
        }
        self.hovered = hovered;
        let target = if hovered { 1. } else { 0. };
        for fan in &mut self.fans {
            fan.set(target, now);
        }
    }
}

/// Where each card sits while a promotion is in flight. Cards are keyed by
/// leaf, so the pane that was picked travels from the rank it held to the
/// front instead of the stack simply re-dealing its marks.
#[derive(Default)]
struct RankTravel {
    /// One spring per leaf, heading for its rank. A card born in the stack
    /// appears at its rank; a reorder starts a fresh beat from the rank the
    /// card is drawn at, so a card picked mid-flight continues without a jump.
    cards: Vec<(EntityId, StickyValue)>,
}

impl RankTravel {
    /// The rank each pane is drawn at, and whether any card is still moving.
    fn ranks(&mut self, leaves: &[EntityId]) -> (Vec<f32>, bool) {
        let now = Instant::now();
        let mut ranks = Vec::with_capacity(leaves.len());
        let mut moving = false;
        for (index, leaf) in leaves.iter().enumerate() {
            let target = index as f32;
            let at = match self.cards.iter().position(|(id, _)| id == leaf) {
                Some(at) => at,
                None => {
                    self.cards.push((
                        *leaf,
                        StickyValue::new(target)
                            .with_length(Duration::from_millis(STACK_MOVE_MS as u64)),
                    ));
                    self.cards.len() - 1
                }
            };
            let spring = &mut self.cards[at].1;
            if (spring.target() - target).abs() > 0.001 {
                // A new order arrives as a discrete event, not as a row that
                // keeps moving, so it starts a fresh beat from the drawn rank:
                // a card picked mid-flight continues without a jump.
                spring.set(target, now);
            }
            moving |= spring.travelling(now);
            ranks.push(spring.value(now));
        }
        // A pane that left the stack leaves its spring behind with it.
        self.cards.retain(|(id, _)| leaves.contains(id));
        (ranks, moving)
    }

    /// Land every card where it belongs, without animating. Called on every
    /// frame when motion is off, so it returns at once once it has landed.
    fn land(&mut self, leaves: &[EntityId]) {
        let now = Instant::now();
        let landed =
            self.cards.len() == leaves.len()
                && self.cards.iter().zip(leaves).enumerate().all(
                    |(index, ((id, spring), leaf))| {
                        id == leaf && spring.target() == index as f32 && !spring.travelling(now)
                    },
                );
        if landed {
            return;
        }
        self.cards = leaves
            .iter()
            .enumerate()
            .map(|(index, leaf)| {
                (
                    *leaf,
                    StickyValue::new(index as f32)
                        .with_length(Duration::from_millis(STACK_MOVE_MS as u64)),
                )
            })
            .collect();
    }
}

/// One subagent's row under the session row that owns it.
const SUB_ROW_HEIGHT: f32 = 28.;
/// The gap above each subagent row; the same pitch the session rows keep.
const SUB_ROW_GAP: f32 = 2.;
/// Subagent rows drawn at most: the newest ones. The pane's own panel keeps
/// the whole list; the rail is for the runs still worth a glance.
pub(crate) const SUB_ROWS_MAX: usize = 8;

/// Whether a session row's subagents are open, and how far along the travel
/// is. Kept per row; a row that leaves the rail comes back closed.
#[derive(Default)]
pub(crate) struct SubRows {
    open: bool,
    share: Option<StickyValue>,
}

impl SubRows {
    /// Open or shut, leaving from wherever the rows are drawn right now: MOVE
    /// to open and STATE to shut, the way a group folds.
    pub(crate) fn toggle(&mut self, now: Instant) {
        self.open = !self.open;
        let target = if self.open { 1. } else { 0. };
        let from = self
            .share
            .map(|spring| spring.value(now))
            .unwrap_or(1. - target);
        let mut spring = StickyValue::new(from).with_length(if self.open { MOVE } else { STATE });
        spring.set(target, now);
        self.share = Some(spring);
    }

    /// How open the rows are this frame, and whether they are still moving.
    fn share(&self, motion: bool, now: Instant) -> (f32, bool) {
        match (motion, self.share) {
            (true, Some(spring)) => (spring.value(now), spring.travelling(now)),
            _ => (if self.open { 1. } else { 0. }, false),
        }
    }
}

/// The slot a session row's card stack sits in: a 28×23 front card and the two
/// slivers behind it, each ending [`STACK_STEP`] further right, fill it
/// exactly (`28 + 2 * 3 = 34`).
pub(crate) const STACK_SLOT: f32 = 34.;
/// The box the cards are centred in.
const STACK_HEIGHT: f32 = 26.;
/// The front card: a Rex-style 28×23 (6:5) landscape badge, distinctly wider
/// than it is tall without crowding a two-line session row.
pub(crate) const STACK_TILE: f32 = 28.;
/// How much further right each card behind ends (`28 + 2 * 3 = 34 = STACK_SLOT`).
const STACK_STEP: f32 = 3.;
/// How much smaller each card behind is than the one in front of it.
const STACK_SHRINK: f32 = 2.;
/// How far each card behind slides out while the stack is hovered.
const STACK_FAN: f32 = 3.;
/// The fan's travel time: the same MOVE beat as every other sidebar structure.
const STACK_FAN_MS: f32 = MOVE_MS as f32;
/// How much later each card behind the front one starts its travel, so the
/// cards settle in sequence (300 / 360 / 420ms over three layers) instead of
/// stopping together. A fifth of the travel per layer: the front card is
/// clearly done while the slivers behind are still moving, which is the part
/// that reads as a hand of cards being gathered, not three marks in lockstep.
const STACK_FAN_TAIL_MS: f32 = 60.;
/// Cards drawn at most; past that a badge carries the count.
const STACK_LAYERS: usize = 3;
/// A card's outer corner radius, as a share of its width (`24 * 0.3125 = 7.5px`),
/// giving an exact concentric `5.5px` inner corner after the `2px` two-layer
/// frame inset. Shared with the pane header's mark.
pub(crate) const STACK_RADIUS: f32 = 0.3125;
/// A Rex-style 6:5 landscape card (`24 × 20` at the rail's tile size). The
/// mark stays square and centred, so only the plate gives up height.
pub(crate) const STACK_ASPECT: f32 = 5. / 6.;
/// How far the front card leans, in degrees. Only a split row leans: one card
/// is the row's own icon and stays upright, so a session that gains a pane is
/// the only thing that gains the tilt.
const STACK_TILT: f32 = 4.;
/// How long a promoted card takes to reach the front: the TRAVEL beat, shared
/// with the selection pill's cross-row move.
const STACK_MOVE_MS: f32 = TRAVEL_MS as f32;
/// The ring that cuts a card out of the row: the plate's box grown by this
/// much and painted in the row's own surface. One pixel is all the separation
/// a stack needs from the row under it.
const CARD_RING: f32 = 1.;
/// Outer border stroke of Layer 1 (`1px` light outer frame).
pub(crate) const CARD_OUTER_BORDER: f32 = 1.;
/// Padding gutter between Layer 1's outer border and Layer 2's icon plate (`1px`).
pub(crate) const CARD_FRAME_PAD: f32 = 1.;
/// Total inset from Layer 1's outer edge to Layer 2's icon plate (`2px`).
pub(crate) const CARD_FRAME_INSET: f32 = CARD_OUTER_BORDER + CARD_FRAME_PAD;
/// Minimum card width that wears the two-layer Rex frame; smaller micro-badges
/// (16px subagent rows, 8px corner marks) paint the icon layer directly.
pub(crate) const CARD_DOUBLE_MIN: f32 = 19.;
/// Very thin, very light hairline hugging Layer 2's icon plate (`0.5px`).
pub(crate) const CARD_BORDER: f32 = 0.5;
/// The slot a subagent row's status dot sits in. Seven pixels — exactly the
/// session row's state dot — so the two marks fill the same width, end on the
/// same 15px inset (this slot carries a 3px trailing margin), and share a
/// centre line. The old 14px slot pushed it 3px right of that column.
const SUB_DOT_SLOT: f32 = 7.;

/// The row colours a stack's badges and corner marks sit on. The cards
/// themselves keep only their own brand hairline — never a row-coloured outer
/// ring — so hover, press and tab selection never alter a card's border.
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
    /// A sleeping card keeps its identity but uses quieter brand paint.
    pub(crate) dimmed: bool,
    pub(crate) status: Option<AgentStatus>,
    pub(crate) ssh: Option<u32>,
    /// The machine a pane still connecting is dialling.
    pub(crate) machine: Option<SharedString>,
    /// Whether this pane's agent has subagent runs. Shown as a clean inline
    /// branch pill in the row's title line rather than crowding the main icon.
    pub(crate) subagents: bool,
    /// Number of subagent runs owned by this pane (for the inline `↳ N` pill).
    pub(crate) subagent_count: usize,
    /// Whether any subagent run on this pane is actively running.
    pub(crate) subagent_running: bool,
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
/// way and further, so the group reads as a Rex-style hand of cards rather than
/// a symmetric fan. Hovering deepens the lean along the same lanes.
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
#[derive(Clone, Copy)]
pub(crate) struct CardPaint {
    pub(crate) field: u32,
    pub(crate) ink: u32,
    pub(crate) mark: f32,
    pub(crate) nudge: (f32, f32),
}

/// The shell's tile on a dark rail, and the same tile turned over for a light
/// one: same chevron, same shape, the two inks swapped.
const SHELL_DARK: (u32, u32) = (0x17171A, 0xECEAE4);
const SHELL_LIGHT: (u32, u32) = (0xF7F7F5, 0x2A2A2E);

pub(crate) fn card_paint(agent: Option<CLIAgent>, dark_rail: bool) -> CardPaint {
    let Some(agent) = agent else {
        // A shell, or a pane still connecting: the terminal's own tile, dark
        // on a dark rail and light on a light one.
        // The chevron's size and its left bias are laid out in
        // `icons/tty7-terminal-card.svg`, in the card's own square, so `mark`
        // and `nudge` stay neutral — `stack_card` does not read them for a
        // shell, and changing them here would do nothing.
        let (field, ink) = if dark_rail { SHELL_DARK } else { SHELL_LIGHT };
        return CardPaint {
            field,
            ink,
            mark: 1.,
            nudge: (0., 0.),
        };
    };
    let (scale, dx, dy) = agent.mark_geometry();
    // Pi, Codex and Grok sit on a neutral card that turns over with the
    // theme; see `agent_plate_on`.
    let (field, ink) = match crate::ui::presets::agent_plate_on(agent, dark_rail) {
        (field, _) if agent == CLIAgent::Claude => (field, 0xFFF4EC),
        pair => pair,
    };
    let mark = match agent {
        CLIAgent::Claude => 0.58,
        CLIAgent::Codex => 0.57,
        CLIAgent::Pi => 0.46,
        _ => scale * 0.72,
    };
    CardPaint {
        field,
        ink,
        mark,
        nudge: (dx, dy),
    }
}

/// Quiet the brand field and glyph while preserving their identity. This is
/// deliberately paint-only: the card's size, radius and hairline remain the
/// same in awake and sleeping rows.
fn dim_card_paint(mut paint: CardPaint, dark_rail: bool) -> CardPaint {
    let toward = if dark_rail { 0x000000 } else { 0x24262b };
    paint.field = crate::ui::presets::mix(paint.field, toward, 0.22);
    paint.ink = crate::ui::presets::mix(paint.ink, toward, 0.16);
    paint
}

fn field_luma(field: u32) -> f32 {
    let c = |shift: u32| ((field >> shift) & 0xFF) as f32 / 255.;
    0.2126 * c(16) + 0.7152 * c(8) + 0.0722 * c(0)
}

/// Layer 1's subtle translucent cushion between the outer border and Layer 2's
/// icon plate, so the row surface shows cleanly through the gap.
pub(crate) fn card_frame_gutter(dark_rail: bool) -> gpui::Hsla {
    if dark_rail {
        gpui::white().opacity(0.03)
    } else {
        gpui::white().opacity(0.75)
    }
}

/// Layer 1's outer border: calm neutral gray on dark rails (`#484B54`), soft
/// neutral frame on light rails.
pub(crate) fn card_outer_edge(dark_rail: bool) -> gpui::Hsla {
    if dark_rail {
        gpui::rgb(0x484B54).into()
    } else {
        gpui::black().opacity(0.15)
    }
}

/// Layer 2's very light, very thin hairline hugging the coloured icon plate.
pub(crate) fn card_inner_edge(field: u32, dark_rail: bool) -> gpui::Hsla {
    let luma = field_luma(field);
    if dark_rail {
        let alpha = if luma < 0.16 { 0.13 } else { 0.11 };
        gpui::white().opacity(alpha)
    } else if luma > 0.80 {
        gpui::black().opacity(0.10)
    } else {
        gpui::black().opacity(0.08)
    }
}

/// Top/bottom RGB stops for Layer 2's restrained overhead ambient gradient
/// (`+7%` light at the top, `-8%` falloff at the bottom) so the brand plate
/// reads like a softly pillowed matte keycap rather than glossy plastic.
pub(crate) fn card_plate_stops(field: u32) -> (u32, u32) {
    (
        crate::ui::presets::mix(field, 0xFFFFFF, 0.07),
        crate::ui::presets::mix(field, 0x000000, 0.08),
    )
}

/// Vertical ambient-light fill for Layer 2's brand plate, shared between
/// `session_icon_shaded` (global unified component) and `stack_card`.
pub(crate) fn card_plate_fill(field: u32) -> gpui::Background {
    let (top, bot) = card_plate_stops(field);
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(gpui::Hsla::from(gpui::rgb(top)), 0.),
        gpui::linear_color_stop(gpui::Hsla::from(gpui::rgb(bot)), 1.),
    )
}

/// Layer 1's subtle outer grounding shadow + whisper top inner catchlight.
pub(crate) fn card_outer_shadows(dark_rail: bool) -> Vec<gpui::BoxShadow> {
    let (drop, top_glint) = if dark_rail {
        (gpui::black().opacity(0.22), gpui::white().opacity(0.07))
    } else {
        (
            gpui::Hsla::from(gpui::rgb(0x0F172A)).opacity(0.08),
            gpui::white().opacity(0.75),
        )
    };
    vec![
        gpui::BoxShadow {
            color: drop,
            offset: gpui::point(px(0.), px(1.)),
            blur_radius: px(2.),
            spread_radius: px(0.),
            inset: false,
        },
        gpui::BoxShadow {
            color: top_glint,
            offset: gpui::point(px(0.), px(0.5)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
    ]
}

/// Layer 2's subtle micro-bevel (top glint + bottom lip shade) and tiny
/// contact drop onto Layer 1's padding gutter.
pub(crate) fn card_inner_shadows(field: u32, dark_rail: bool) -> Vec<gpui::BoxShadow> {
    let luma = field_luma(field);
    let neutral = luma < 0.16 || luma > 0.80;
    let (top_glint, bot_shade, drop) = if dark_rail {
        (
            gpui::white().opacity(if neutral { 0.13 } else { 0.18 }),
            gpui::black().opacity(0.15),
            gpui::black().opacity(0.22),
        )
    } else {
        (
            gpui::white().opacity(if neutral { 0.65 } else { 0.28 }),
            gpui::black().opacity(0.09),
            gpui::Hsla::from(gpui::rgb(0x0F172A)).opacity(0.09),
        )
    };
    vec![
        gpui::BoxShadow {
            color: top_glint,
            offset: gpui::point(px(0.), px(0.6)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
        gpui::BoxShadow {
            color: bot_shade,
            offset: gpui::point(px(0.), px(-0.6)),
            blur_radius: px(0.),
            spread_radius: px(0.),
            inset: true,
        },
        gpui::BoxShadow {
            color: drop,
            offset: gpui::point(px(0.), px(0.75)),
            blur_radius: px(1.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

/// Vertical stroke gradient for Layer 2's fine `0.5px` bevelled perimeter inside
/// rotated canvas cards (`stack_card`): top catchlight fading to soft bottom
/// weight so rotated split-stack cards match `session_icon_shaded` cleanly.
fn card_inner_rim_gradient(field: u32, dark_rail: bool) -> gpui::Background {
    let luma = field_luma(field);
    let neutral = luma < 0.16 || luma > 0.80;
    let (top, bot) = if dark_rail {
        (
            gpui::white().opacity(if neutral { 0.16 } else { 0.20 }),
            gpui::black().opacity(0.16),
        )
    } else {
        (
            gpui::white().opacity(if neutral { 0.65 } else { 0.30 }),
            gpui::black().opacity(0.11),
        )
    };
    gpui::linear_gradient(
        180.,
        gpui::linear_color_stop(top, 0.),
        gpui::linear_color_stop(bot, 1.),
    )
}

/// Whether a plate's glyph is light enough to benefit from a `0.5px` dark
/// contact micro-shadow behind it.
pub(crate) fn card_glyph_needs_lift(field: u32) -> bool {
    field_luma(field) < 0.72
}

/// Opaque fallback hairline for tiny single-layer micro-marks (subagent marks
/// and 16px sub-rows).
pub(crate) fn card_edge(field: u32, dark_rail: bool) -> Option<u32> {
    let luma = field_luma(field);
    let (toward, t) = match (luma < 0.16, luma > 0.80, dark_rail) {
        (true, _, true) => (0xFFFFFF, 0.16),
        (true, _, false) => (0xFFFFFF, 0.16),
        (_, true, true) => (0x000000, 0.12),
        (_, true, false) => (0x000000, 0.12),
        (_, _, true) => (0xFFFFFF, 0.14),
        (_, _, false) => (0x000000, 0.09),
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

/// One session icon, whether it has one pane or several. Every plate is flat,
/// square and upright; split panes reveal only a quiet stepped edge behind it.
/// The mark stays a sprite with its own optical nudge and shared centre.
fn stack_card(
    id: SharedString,
    agent: Option<CLIAgent>,
    size: f32,
    left: f32,
    tilt: f32,
    stacked: bool,
    opacity: f32,
    dimmed: bool,
    surface: &StackSurface,
) -> gpui::Stateful<gpui::Div> {
    let paint = card_paint(agent, surface.dark);
    let paint = dimmed
        .then(|| dim_card_paint(paint, surface.dark))
        .unwrap_or(paint);
    let turn = tilt.to_radians();
    let dark = surface.dark;
    let row_fill = surface.fill;
    let gutter = card_frame_gutter(dark);
    let outer_edge = card_outer_edge(dark);
    let plate_fill = card_plate_fill(paint.field);
    let inner_rim = card_inner_rim_gradient(paint.field, dark);
    let outer_drop = if dark {
        gpui::black().opacity(if stacked { 0.24 } else { 0.18 })
    } else {
        gpui::Hsla::from(gpui::rgb(0x0F172A)).opacity(if stacked { 0.10 } else { 0.07 })
    };
    let inner_drop = if dark {
        gpui::black().opacity(0.20)
    } else {
        gpui::Hsla::from(gpui::rgb(0x0F172A)).opacity(0.08)
    };
    let glyph_lift = card_glyph_needs_lift(paint.field);
    let plate_radius = size * STACK_RADIUS;
    // The plate is wider than it is tall (6:5); the mark keeps its square and
    // sits in the middle of the inner brand plate. Whole pixels keep edges crisp.
    let tall = (size * STACK_ASPECT).round();
    let double = size >= CARD_DOUBLE_MIN;
    let frame_inset = if double { CARD_FRAME_INSET } else { 0. };
    let inner_w = (size - 2. * frame_inset).max(1.);
    let inner_h = (tall - 2. * frame_inset).max(1.);
    let mark_left = CARD_RING + (size - inner_w) / 2.;
    let mark_top = CARD_RING + (tall - inner_w) / 2.;
    let shell_left = CARD_RING + (size - inner_h) / 2.;
    let shell_top = CARD_RING + (tall - inner_h) / 2.;
    let mark = match agent {
        Some(agent) => Icon::empty()
            .path(agent.icon_path())
            .absolute()
            .left(px(mark_left))
            .top(px(mark_top))
            .size(px(inner_w))
            .text_color(gpui::rgb(paint.ink))
            // The mark keeps its own side inside the inner brand plate: scale it
            // around the card's centre, then apply the mark's optical nudge.
            .transform(
                gpui::Transformation::rotate(gpui::radians(turn))
                    .with_scaling(gpui::size(paint.mark, paint.mark))
                    .with_translation(gpui::point(
                        px(inner_w * paint.nudge.0),
                        px(inner_w * paint.nudge.1),
                    )),
            ),
        // The terminal's chevron is drawn in a square; fit it to the inner
        // plate's height and centre it horizontally inside the 6:5 frame.
        None => Icon::empty()
            .path("icons/tty7-terminal-card.svg")
            .absolute()
            .left(px(shell_left))
            .top(px(shell_top))
            .size(px(inner_h))
            .text_color(gpui::rgb(paint.ink))
            .transform(gpui::Transformation::rotate(gpui::radians(turn))),
    };
    let glyph_shadow = glyph_lift.then(|| {
        let shadow_ink = gpui::black().opacity(if dark { 0.14 } else { 0.08 });
        match agent {
            Some(agent) => Icon::empty()
                .path(agent.icon_path())
                .absolute()
                .left(px(mark_left))
                .top(px(mark_top + 0.5))
                .size(px(inner_w))
                .text_color(shadow_ink)
                .transform(
                    gpui::Transformation::rotate(gpui::radians(turn))
                        .with_scaling(gpui::size(paint.mark, paint.mark))
                        .with_translation(gpui::point(
                            px(inner_w * paint.nudge.0),
                            px(inner_w * paint.nudge.1),
                        )),
                ),
            None => Icon::empty()
                .path("icons/tty7-terminal-card.svg")
                .absolute()
                .left(px(shell_left))
                .top(px(shell_top + 0.5))
                .size(px(inner_h))
                .text_color(shadow_ink)
                .transform(gpui::Transformation::rotate(gpui::radians(turn))),
        }
    });
    div()
        .id(id.clone())
        .when(cfg!(test), {
            let id = id.clone();
            move |d| d.debug_selector(move || id.to_string())
        })
        .absolute()
        .left(px(left - CARD_RING))
        .top(px(((STACK_HEIGHT - tall) / 2.).round() - CARD_RING))
        .w(px(size + 2. * CARD_RING))
        .h(px(tall + 2. * CARD_RING))
        .opacity(opacity)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    // Two-layer Rex card with restrained tactile depth:
                    // Layer 1: 1px neutral gray outer border + subtle contact
                    // drop (backed by row_fill in split stacks so overlapping
                    // cards never bleed through the 1px gutter).
                    // Layer 2: gently lit (±7%) brand plate + tiny gutter drop
                    // + fine 0.5px overhead-bevelled hairline.
                    let outer = bounds.inset(px(CARD_RING));
                    if double {
                        let outer_shadow = Bounds {
                            origin: gpui::point(outer.origin.x, outer.origin.y + px(0.85)),
                            size: outer.size,
                        };
                        if let Some(path) = rounded_rect(outer_shadow, px(plate_radius), turn) {
                            window.paint_path(path, outer_drop);
                        }
                        if stacked
                            && let Some(path) = rounded_rect(outer, px(plate_radius), turn)
                        {
                            window.paint_path(path, gpui::rgb(row_fill));
                        }
                        if let Some(path) = rounded_rect(outer, px(plate_radius), turn) {
                            window.paint_path(path, gutter);
                        }
                        if let Some(path) = rounded_rect_stroke(
                            outer.inset(px(CARD_OUTER_BORDER / 2.)),
                            px((plate_radius - CARD_OUTER_BORDER / 2.).max(0.)),
                            turn,
                            px(CARD_OUTER_BORDER),
                        ) {
                            window.paint_path(path, outer_edge);
                        }
                    }
                    let inner = outer.inset(px(frame_inset));
                    let inner_radius = (plate_radius - frame_inset).max(1.5);
                    if double {
                        let inner_shadow = Bounds {
                            origin: gpui::point(inner.origin.x, inner.origin.y + px(0.75)),
                            size: inner.size,
                        };
                        if let Some(path) = rounded_rect(inner_shadow, px(inner_radius), turn) {
                            window.paint_path(path, inner_drop);
                        }
                    }
                    if let Some(path) = rounded_rect(inner, px(inner_radius), turn) {
                        window.paint_path(path, plate_fill);
                    }
                    if let Some(path) = rounded_rect_stroke(
                        inner.inset(px(CARD_BORDER / 2.)),
                        px((inner_radius - CARD_BORDER / 2.).max(0.)),
                        turn,
                        px(CARD_BORDER),
                    ) {
                        window.paint_path(path, inner_rim);
                    }
                },
            )
            .absolute()
            .inset_0(),
        )
        .children(glyph_shadow)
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
            false,
            1.,
            false,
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
        // The top corner: the bottom one belongs to the pane in hand — its
        // subagent mark and its connection dot — and a count is about the
        // whole stack, not about that pane.
        .top(px(-3.))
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

/// A session row's subagent rows: open or shut, and where the travel is.
/// Keyed by the row, so the label's double-click and the rows read one state.
pub(crate) fn sub_rows_state(
    tab: TabId,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Entity<SubRows> {
    window.use_keyed_state(SharedString::from(format!("sub-rows-{tab}")), cx, |_, _| {
        SubRows::default()
    })
}

impl Tty7App {
    /// The panes of a session row as the stack draws them, front first: the
    /// pane in hand, then the others in pane order.
    pub(crate) fn tab_pane_faces(&self, index: usize, window: &Window, cx: &App) -> Vec<PaneFace> {
        let Some(tab) = self.tabs.get(index) else {
            return Vec::new();
        };
        // A sleeping tab has no live panes to ask, but its saved layout and
        // summary still record every pane's agent. Draw those cards so a
        // hibernated tab never loses its icon (or its split stack).
        if tab.is_asleep() {
            fn collect_agents(
                node: &crate::core::session::SessionPane,
                out: &mut Vec<Option<CLIAgent>>,
            ) {
                match node {
                    crate::core::session::SessionPane::Leaf { agent, .. } => out.push(*agent),
                    crate::core::session::SessionPane::Split { a, b, .. } => {
                        collect_agents(a, out);
                        collect_agents(b, out);
                    }
                }
            }
            let mut agents = Vec::new();
            if let Some(layout) = tab.asleep_layout() {
                collect_agents(layout, &mut agents);
            }
            let view_agent = tab.asleep_agent();
            if agents.is_empty() {
                agents.push(view_agent);
            } else if agents.len() == 1 && agents[0].is_none() {
                agents[0] = view_agent;
            } else if let Some(front_agent) = view_agent
                && let Some(pos) = agents.iter().position(|a| *a == Some(front_agent))
            {
                let front = agents.remove(pos);
                agents.insert(0, front);
            }
            return agents
                .into_iter()
                .enumerate()
                .map(|(n, agent)| PaneFace {
                    leaf: EntityId::from((n + 1) as u64),
                    agent,
                    dimmed: true,
                    status: None,
                    ssh: None,
                    machine: None,
                    subagents: false,
                    subagent_count: 0,
                    subagent_running: false,
                })
                .collect();
        }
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
                    dimmed: false,
                    status: terminal.and_then(|t| t.read(cx).agent_session().map(|s| s.status)),
                    ssh: self.pane_ssh_dot(slot, cx),
                    machine: match slot {
                        PaneSlot::Connecting(pending) => Some(pending.read(cx).machine.clone()),
                        PaneSlot::Ready(_) => None,
                    },
                    subagents: terminal.is_some_and(|t| t.read(cx).has_subagents()),
                    subagent_count: terminal
                        .and_then(|t| t.read(cx).subagents().map(|s| s.runs.len()))
                        .unwrap_or(0),
                    subagent_running: terminal
                        .and_then(|t| {
                            let view = t.read(cx);
                            let snap = view.subagents()?;
                            let cut = view.subagents_stale_cutoff_for(&snap);
                            Some(
                                cut.is_none()
                                    && snap.runs.iter().any(|r| r.status == Status::Running),
                            )
                        })
                        .unwrap_or(false),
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
        interactive: bool,
        centered: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        // In expanded rows the slot keeps fixed `STACK_SLOT` so every title
        // starts on the same x; in the single-column icon rail it shrinks to
        // the stack's actual visual width so 1-, 2- and 3-pane cards all share
        // the rail's exact horizontal centre.
        let slot_w = if centered {
            let layers = panes.len().clamp(1, STACK_LAYERS);
            STACK_TILE + (layers - 1) as f32 * STACK_STEP
        } else {
            STACK_SLOT
        };
        let mut stack = div()
            .relative()
            .flex_none()
            .flex_shrink_0()
            .w(px(slot_w))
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
                lean,
                opacity,
                panes[i].dimmed,
                surface,
            );
            // Only a card behind the front one can be promoted, and a card
            // pushed past the stack is a sliver nobody can see, so neither
            // takes a click. The front card lets the click through to the
            // stack, which opens the pane list.
            stack = stack.child(match interactive && opacity > 0.5 && k > 0.5 {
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
        // the plain avatar kept it. The count sits on the top corner, so the
        // two never meet; a pane with subagents wears their mark on this
        // corner, and the dot steps across to the other one. While a
        // promoted card travels, `panes` is already in the new order but the
        // card at the front is still the old one, so take the pane whose card
        // is drawn there rather than `panes[0]`.
        let front = panes
            .iter()
            .zip(ranks)
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(pane, _)| pane);
        if let Some(rgb) = front.and_then(|p| p.ssh) {
            stack = stack.child(
                div()
                    .absolute()
                    .left(px(STACK_TILE - 4.))
                    .top(px((STACK_HEIGHT - (STACK_TILE * STACK_ASPECT).round()) / 2.
                        + (STACK_TILE * STACK_ASPECT).round()
                        - 4.))
                    .size(px(6.))
                    .rounded_full()
                    .bg(gpui::rgb(rgb))
                    .border_1()
                    .border_color(gpui::rgb(surface.fill)),
            );
        }
        stack
    }

    /// The pane in hand's subagents as rows hanging off its session row, and
    /// the height they take this frame. `None` while they are shut, when the
    /// pane has none, or when the rail is too narrow to print them.
    ///
    /// They are that pane's, like the corner mark: promoting a pane without
    /// subagents takes the rows away with the mark, and coming back restores
    /// them, because the row remembers it was open.
    pub(crate) fn sub_rows(
        &self,
        index: usize,
        tab: TabId,
        front: Option<&PaneFace>,
        state: &gpui::Entity<SubRows>,
        dark: bool,
        motion: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(gpui::AnyElement, f32)> {
        let front = front.filter(|face| face.subagents)?;
        let (share, travelling) = state.read(cx).share(motion, Instant::now());
        if travelling {
            window.request_animation_frame();
        }
        if share <= 0.001 {
            return None;
        }
        let leaf = front.leaf;
        let terminal = self
            .tabs
            .get(index)?
            .pane
            .leaves()
            .into_iter()
            .find(|slot| slot.entity_id() == leaf)
            .and_then(|slot| slot.terminal().cloned())?;
        let (snapshot, stale_cut) = {
            let view = terminal.read(cx);
            let snapshot = view.subagents()?;
            let cut = view.subagents_stale_cutoff_for(&snapshot);
            (snapshot, cut)
        };
        let skip = snapshot.runs.len().saturating_sub(SUB_ROWS_MAX);
        let runs = &snapshot.runs[skip..];
        if runs.is_empty() {
            return None;
        }
        let sf = cx.global::<crate::ui::presets::Surfaces>().sidebar;
        let fills = *cx.global::<crate::ui::presets::ActiveFills>();
        let muted = cx.theme().muted_foreground;
        let rail = muted.opacity(0.4);
        let last = runs.len() - 1;
        // The rail drops from the middle of the session row's front card.
        let row_pad = crate::ui::sidebar_rows::row_metrics::ROW_PAD;
        let stem = row_pad + STACK_TILE / 2. - 0.5;
        let mid = (SUB_ROW_HEIGHT / 2.).round();
        let rows = runs.iter().enumerate().map(|(n, run)| {
            let stale = stale_cut.is_some() && run.status.running();
            let dot = match run.status {
                Status::Running if !stale => fills.sidebar_warning,
                Status::Completed => fills.sidebar_success,
                Status::Error => fills.sidebar_danger,
                _ => fills.sidebar_idle,
            };
            let title: SharedString = match run.title.trim() {
                "" => run.name.clone().into(),
                title => title.to_string().into(),
            };
            let elapsed = crate::ui::subagent_runtime::elapsed_at(run, stale_cut);
            let state = crate::ui::subagent_runtime::status_label(if stale {
                Status::Interrupted
            } else {
                run.status
            });
            let tip = format!("{} · {state} · {elapsed}", run.name);
            let run_id = run.id.clone();
            div()
                .relative()
                .w_full()
                .flex_shrink_0()
                .pt(px(SUB_ROW_GAP))
                .when(run.status.running() && !stale, |row| {
                    row.child(super::activity_clock::ActivityClock::marker(
                        &self.activity_clock,
                        super::activity_clock::Cadence::Elapsed,
                    ))
                })
                // The elbow into this row, starting in the gap above it so the
                // rail is one unbroken line down from the session's card.
                .child(
                    div()
                        .absolute()
                        .left(px(stem))
                        .top(px(0.))
                        .w(px(9.))
                        .h(px(SUB_ROW_GAP + mid))
                        .border_l_1()
                        .border_b_1()
                        .rounded_bl(px(6.))
                        .border_color(rail),
                )
                .when(n < last, |row| {
                    row.child(
                        div()
                            .absolute()
                            .left(px(stem))
                            .top(px(SUB_ROW_GAP + mid - 6.))
                            .bottom(px(0.))
                            .w(px(1.))
                            .bg(rail),
                    )
                })
                .child(
                    h_flex()
                        .id(SharedString::from(format!("sub-row-{tab}-{run_id}")))
                        .when(cfg!(test), |row| {
                            row.debug_selector(move || format!("sub-row-{tab}-{n}"))
                        })
                        .h(px(SUB_ROW_HEIGHT))
                        .ml(px(stem + 12.))
                        .pl(px(4.))
                        .pr(px(row_pad))
                        .gap(px(6.))
                        .items_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(move |s| s.bg(gpui::rgb(sf.hover)))
                        .active(move |s| s.bg(gpui::rgb(sf.pressed)))
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.activate_subagent_run(index, leaf, &run_id, window, cx);
                        }))
                        .child(crate::ui::sidebar_rows::session_icon_shaded(
                            front.agent,
                            false,
                            16.,
                            dark,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(gpui::rgb(sf.text_resting))
                                .child(title),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(11.))
                                .text_color(muted)
                                .child(elapsed),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(SUB_DOT_SLOT))
                                .flex()
                                .items_center()
                                // The session's mark sits 3px further in than
                                // the row's content edge; the subagent's does
                                // too. Both are 7px, so the same slot gives
                                // them one right edge and one centre line.
                                .justify_end()
                                .mr(px(3.))
                                .child(
                                    div()
                                        .size(px(SUB_DOT_SLOT))
                                        .rounded_full()
                                        .bg(gpui::rgb(dot))
                                        .when(cfg!(test), |mark| {
                                            mark.debug_selector(move || {
                                                format!("sub-row-dot-{tab}-{n}").into()
                                            })
                                        }),
                                ),
                        ),
                )
        });
        let full = runs.len() as f32 * (SUB_ROW_HEIGHT + SUB_ROW_GAP);
        let height = full * share;
        let block = div()
            .w_full()
            .flex_shrink_0()
            .h(px(height))
            .overflow_hidden()
            .opacity(share)
            .child(v_flex().w_full().flex_shrink_0().children(rows));
        Some((block.into_any_element(), height))
    }

    /// A session row's leading icon: one quiet square badge for a single pane,
    /// and a small upright stack for a split. The badge stays still while the
    /// cards behind reveal themselves, and a click opens the pane picker.
    pub(crate) fn pane_stack(
        &self,
        tab: TabId,
        panes: &[PaneFace],
        surface: &StackSurface,
        motion: bool,
        centered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // Keep the front card unobstructed; subagents are represented cleanly
        // by the inline branch pill in the row's title line.
        let _ = &surface;
        let asleep = self
            .tabs
            .iter()
            .find(|item| item.tree_id.get() == tab)
            .is_some_and(crate::ui::app::Tab::is_asleep);
        if panes.len() <= 1 || asleep {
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
            let ranks: Vec<f32> = (0..panes.len()).map(|i| i as f32).collect();
            let tip = panes
                .first()
                .map(PaneFace::tip)
                .unwrap_or_else(|| t(L10nKey::PanePickerTitle).to_string());
            return self
                .stack_body(
                    tab,
                    panes,
                    &ranks,
                    surface,
                    &[],
                    panes.len() > 1,
                    false,
                    centered,
                    cx,
                )
                .id(SharedString::from(format!("pane-stack-{tab}")))
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .into_any_element();
        }
        let trigger_id = SharedString::from(format!("pane-trigger-{tab}"));
        let state = window.use_keyed_state(trigger_id.clone(), cx, |_, cx| Trigger {
            anchor: Rc::new(Cell::new(None)),
            focus: cx.focus_handle(),
            hovered: false,
            fans: Vec::new(),
        });
        let (fans, travelling) = match motion {
            // Respect reduced motion, but keep the affordance: open/close the
            // fan instantly rather than disabling it.
            true => state.update(cx, |trigger, _| trigger.fans(panes.len(), Instant::now())),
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
        let tip = format!(
            "{}: {}",
            t(L10nKey::PanePickerTitle),
            panes
                .iter()
                .map(PaneFace::tip)
                .collect::<Vec<_>>()
                .join(" · ")
        );
        self.stack_body(
            tab,
            panes,
            &ranks,
            surface,
            &fans,
            true,
            true,
            centered,
            cx,
        )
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
                    // The value springs leave from where they are drawn right
                    // now: the deeper ones may still be settling, and they
                    // must not jump back to a shared start.
                    trigger.set_hovered(now, Instant::now());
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

    #[test]
    fn a_sleeping_card_is_dimmer_without_changing_its_shape() {
        use crate::core::cli_agent::CLIAgent;
        let awake = card_paint(Some(CLIAgent::Claude), true);
        let asleep = dim_card_paint(awake, true);
        assert_ne!(awake.field, asleep.field);
        assert_ne!(awake.ink, asleep.ink);
        assert_eq!(awake.mark, asleep.mark);
        assert_eq!(awake.nudge, asleep.nudge);
        let luminance = |rgb: u32| {
            let r = ((rgb >> 16) & 0xFF) as f32;
            let g = ((rgb >> 8) & 0xFF) as f32;
            let b = (rgb & 0xFF) as f32;
            0.2126 * r + 0.7152 * g + 0.0722 * b
        };
        assert!(luminance(asleep.field) < luminance(awake.field));
        assert!(luminance(asleep.ink) < luminance(awake.ink));
    }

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
        });
        // The keyboard lands with the handover, on the frame that draws the
        // pane the picker chose.
        crate::ui::app::test_window::draw_frames(&mut vcx, 1);
        app.update_in(&mut vcx, |app, window, cx| {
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
    fn switching_tabs_keeps_the_same_card_geometry_and_brand(cx: &mut gpui::TestAppContext) {
        let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
        let (tab, leaf) = app.update_in(&mut vcx, |app, _, _| {
            (
                app.tabs[0].tree_id.get(),
                app.tabs[0].pane.first_leaf().unwrap().entity_id(),
            )
        });
        vcx.run_until_parked();
        let selector = format!("stack-card-{tab}-{}", leaf.as_u64()).leak();
        let before = vcx.debug_bounds(selector).unwrap();
        app.update_in(&mut vcx, |app, window, cx| app.activate(1, window, cx));
        vcx.run_until_parked();
        let after = vcx.debug_bounds(selector).unwrap();
        assert_eq!(before.size, after.size);
        app.update_in(&mut vcx, |app, window, cx| {
            let faces = app.tab_pane_faces(0, window, cx);
            assert_eq!(faces[0].leaf, leaf);
            assert_eq!(faces[0].agent, None);
        });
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
        assert_eq!(slot.size.width, px(STACK_SLOT));
        assert_eq!(slot.size.height, px(26.));
        // Each plate keeps a Rex-style 6:5 landscape aspect, centred vertically
        // in the 34×26 slot. Each box includes the 1px ring around its plate.
        let front = card(0);
        assert_eq!(front.size, gpui::size(px(30.), px(25.)));
        assert_eq!(front.left(), slot.left() - px(1.));
        assert_eq!(front.top(), slot.top() + px(1.));
        let one = card(1);
        assert_eq!(one.size, gpui::size(px(28.), px(24.)));
        assert_eq!(one.left(), slot.left() + px(4.));
        assert_eq!(one.top(), slot.top() + px(1.));
        let two = card(2);
        assert_eq!(two.size, gpui::size(px(26.), px(22.)));
        assert_eq!(two.left(), slot.left() + px(9.));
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

    /// The corner mark and the rows under a session row are the pane in hand's
    /// subagents: a double-click opens them, and promoting a pane that has
    /// none takes both away.
    #[gpui::test]
    fn subagents_hang_off_the_pane_in_hand(cx: &mut gpui::TestAppContext) {
        use crate::core::config::{Config, TabBarPosition};
        use crate::core::subagents::{Mode, Run, Snapshot};
        use crate::daemon::protocol::DaemonMsg;
        use crate::ui::pane::Pane;

        let (app, mut vcx, mut stream) = crate::ui::app::test_window::harness_with_pane(cx);
        let tab = app.update_in(&mut vcx, |app, _, cx| {
            cx.global_mut::<Config>().tab_bar_position = TabBarPosition::Left;
            cx.notify();
            app.tabs[0].tree_id.get()
        });
        vcx.run_until_parked();
        let sub = format!("pane-trigger-sub-{tab}").leak() as &'static str;
        let first_row = format!("sub-row-{tab}-0").leak() as &'static str;
        let second_row = format!("sub-row-{tab}-1").leak() as &'static str;
        assert!(vcx.debug_bounds(sub).is_none(), "no subagents, no mark");

        let run = |id: &str, status: Status| Run {
            id: id.into(),
            name: "Explore".into(),
            title: format!("task {id}"),
            status,
            started_at: 10,
            completed_at: None,
            mode: Mode::Live,
            session: None,
            truncated: false,
            events: Vec::new(),
        };
        DaemonMsg::Subagents(Some(Snapshot {
            v: 1,
            session_id: "root".into(),
            epoch: "epoch".into(),
            seq: 1,
            runs: vec![run("a", Status::Running), run("b", Status::Completed)],
            partial: false,
        }))
        .encode(&mut stream)
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            vcx.run_until_parked();
            if app.update_in(&mut vcx, |app, _, cx| {
                app.tabs[0].pane.terminals()[0].read(cx).has_subagents()
            }) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the pane never took the snapshot"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        app.update_in(&mut vcx, |_, _, cx| cx.notify());
        vcx.run_until_parked();

        let mark = vcx
            .debug_bounds(sub)
            .expect("the pane in hand has subagents");
        let label = vcx
            .debug_bounds("sidebar-label-0")
            .expect("the session row label");
        assert!(mark.size.width > px(0.));
        assert!(
            vcx.debug_bounds(first_row).is_none(),
            "the rows stay shut until asked for"
        );

        // Double-click the row's label: the rows open instead of a rename.
        let at = gpui::point(label.left() + px(16.), label.center().y);
        vcx.simulate_event(gpui::MouseDownEvent {
            position: at,
            modifiers: gpui::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
            first_mouse: false,
        });
        vcx.simulate_event(gpui::MouseUpEvent {
            position: at,
            modifiers: gpui::Modifiers::none(),
            button: MouseButton::Left,
            click_count: 2,
        });
        vcx.run_until_parked();
        let one = vcx
            .debug_bounds(first_row)
            .expect("the first subagent's row");
        let two = vcx
            .debug_bounds(second_row)
            .expect("the second subagent's row");
        assert_eq!(one.size.height, px(SUB_ROW_HEIGHT));
        assert_eq!(two.top() - one.bottom(), px(SUB_ROW_GAP));
        let row_bounds = vcx
            .debug_bounds("sidebar-row-0")
            .expect("the session row");
        assert!(
            one.left() > row_bounds.left(),
            "the rows are indented under the card"
        );

        // A second pane without subagents takes the screen: mark and rows go.
        app.update_in(&mut vcx, |app, window, cx| {
            let first = app.tabs[0].pane.first_leaf().unwrap();
            let other = pending_for_test(cx, "no-subagents".into(), false);
            let leaf = other.entity_id();
            app.tabs[0].pane = Pane::split_node(
                gpui::Axis::Horizontal,
                0.5,
                Pane::leaf(first),
                Pane::leaf(other),
            );
            app.choose_picker_pane(tab, leaf, window, cx);
            cx.notify();
        });
        vcx.run_until_parked();
        let front = app.update_in(&mut vcx, |app, window, cx| {
            app.tab_pane_faces(0, window, cx)
                .first()
                .map(|face| face.subagents)
        });
        assert_eq!(front, Some(false), "the pane in hand has no subagents");
        assert!(
            vcx.debug_bounds(sub).is_none(),
            "the mark left with the pane"
        );
        assert!(vcx.debug_bounds(first_row).is_none(), "and so did its rows");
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

    /// Rex-style 6:5 landscape cards keep a crisp theme-aware accent border on
    /// every brand and neutral plate: a subtle hue-tinted light rim on dark
    /// rails and a quiet deeper rim on light rails.
    #[test]
    fn rex_landscape_cards_keep_six_to_five_ratio_and_theme_aware_border() {
        let tall = (STACK_TILE * STACK_ASPECT).round();
        assert_eq!((STACK_TILE, tall), (28., 23.));

        // Layer 1 has a neutral gray outer border on dark rails, a soft
        // neutral border on light rails, and restrained grounding shadows.
        let dark_outer = card_outer_edge(true);
        let light_outer = card_outer_edge(false);
        assert!(dark_outer.l > 0.25 && dark_outer.l < 0.45 && dark_outer.s < 0.15);
        assert!(light_outer.l < 0.1 && light_outer.a > 0.1);
        assert_ne!(card_frame_gutter(true), card_frame_gutter(false));
        assert_eq!(card_outer_shadows(true).len(), 2);
        assert_eq!(card_outer_shadows(false).len(), 2);

        // Layer 2 wears a restrained overhead ambient gradient (±7%), a very
        // light, very thin border, and a micro-bevel + gutter contact drop.
        for field in [0xD97757, 0x4285F4, 0x26272C, 0xF4F4F2] {
            let (top, bot) = card_plate_stops(field);
            assert!(field_luma(top) > field_luma(field));
            assert!(field_luma(bot) < field_luma(field));
            assert_eq!(card_inner_shadows(field, true).len(), 3);
            assert_eq!(card_inner_shadows(field, false).len(), 3);

            let dark_inner = card_inner_edge(field, true);
            let light_inner = card_inner_edge(field, false);
            assert!(dark_inner.l > 0.9 && dark_inner.a <= 0.15);
            assert!(light_inner.l < 0.1 && light_inner.a <= 0.12);
        }
    }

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
        // Front 24px card plus two 3px slivers fill the 30px slot exactly.
        assert_eq!(STACK_SLOT, STACK_TILE + 2. * STACK_STEP);
    }

    /// The springs a trigger builds, on a fixed clock.
    fn fan_springs(now: Instant) -> Vec<StickyValue> {
        let mut fans: Vec<StickyValue> = (0..STACK_LAYERS)
            .map(|index| {
                StickyValue::new(0.)
                    .with_length(Duration::from_millis(STACK_FAN_MS as u64))
                    .with_delay(Duration::from_millis(
                        (index as f32 * STACK_FAN_TAIL_MS) as u64,
                    ))
            })
            .collect();
        for fan in &mut fans {
            fan.set(1., now);
        }
        fans
    }

    #[test]
    fn the_cards_behind_settle_after_the_front_card() {
        let now = Instant::now();
        let fans = fan_springs(now);
        let at = |ms: f32| now + Duration::from_millis(ms as u64);
        // Halfway through the front card's travel the slivers behind have had
        // less time of their own, so the stack reads as unfurling in order.
        let half = STACK_FAN_MS / 2.;
        let front = fans[0].value(at(half));
        let second = fans[1].value(at(half));
        let third = fans[2].value(at(half));
        assert!(
            front > second && second > third && third > 0.,
            "the cards open front first: {front} {second} {third}"
        );
        // The front settles on MOVE; each card behind settles one step later.
        assert!(!fans[0].travelling(at(STACK_FAN_MS)));
        assert!(fans[1].travelling(at(STACK_FAN_MS)));
        assert!(fans[2].travelling(at(STACK_FAN_MS)));
        assert!(!fans[2].travelling(at(STACK_FAN_MS + 2. * STACK_FAN_TAIL_MS)));
        // Once every card has had its time, each reads the target exactly.
        let settled = at(STACK_FAN_MS + 2. * STACK_FAN_TAIL_MS);
        for fan in &fans {
            assert_eq!(fan.value(settled), 1.);
        }
    }

    #[test]
    fn a_reversed_fan_leaves_from_where_each_card_was_drawn() {
        // Leaving halfway through the opening: each card travels back from the
        // fan it actually holds, so nothing snaps shut before it moves.
        let now = Instant::now();
        let mut fans = fan_springs(now);
        let half = now + Duration::from_millis((STACK_FAN_MS / 2.) as u64);
        let drawn: Vec<f32> = fans.iter().map(|fan| fan.value(half)).collect();
        for fan in &mut fans {
            fan.set(0., half);
        }
        for (fan, drawn) in fans.iter().zip(&drawn) {
            assert_eq!(fan.value(half), *drawn);
        }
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
        for (_, spring) in &mut travel.cards {
            spring.backdate(Duration::from_millis(120));
        }
        let (ranks, moving) = travel.ranks(&order);
        assert!(moving, "the move is still under way");
        assert!(
            ranks[0] < 1.0,
            "the promoted card has advanced toward the front: {ranks:?}"
        );
        // Drawing the same order again must keep the clocks it started with.
        // Restarting them here is what made the move crawl and vary by frame
        // rate.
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
        for (_, spring) in &mut travel.cards {
            spring.backdate(Duration::from_millis(240));
        }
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
