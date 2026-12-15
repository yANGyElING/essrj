//! Row chrome shared by the sidebar's non-tab sections (Agents, Recent) and
//! by the pane header.
//!
//! The tab list itself lives in [`crate::ui::tab_sidebar`], which the upstream
//! rail owns; the numbers here are the ones those two sections have to agree
//! on so their rows line up with each other, and nothing more.

/// The row chrome the text budget has to be measured around. These are the
/// numbers the layout is built from, not a second guess at it — a row that
/// elides against a budget wider than it really has falls back to CSS
/// truncation, which drops the tail these sections exist to keep.
pub(crate) mod row_metrics {
    /// Horizontal padding of the scrolling lists, matching the tab rail.
    pub(crate) const LIST_PAD: f32 = 8.;
    /// Horizontal padding on the row itself.
    pub(crate) const ROW_PAD: f32 = 7.;
    /// `gap_2` between the row's children.
    pub(crate) const GAP: f32 = 8.;
}

/// The global CLI agent icon component: a Rex-style 6:5 landscape brand card
/// (two-layer framed at `>= 19px`, single-plate at smaller micro sizes).
/// Every surface that identifies an agent — sidebar session rows, Recent,
/// Inbox, pane headers, top tab chips, hover previews, Ask Center and Settings
/// — reuses this same component so an agent never wears two different marks.
pub(crate) fn agent_icon(
    agent: crate::core::cli_agent::CLIAgent,
    size: f32,
    dark: bool,
) -> gpui::Div {
    session_icon_shaded(Some(agent), false, size, dark)
}

/// The tile a session row leads with, drawn with the same brand paint,
/// Rex-style 6:5 landscape aspect and double-bordered theme-aware frame as the
/// sidebar's front card. The pane header uses this too, so one pane never has
/// two different marks.
pub(crate) fn session_icon_shaded(
    agent: Option<crate::core::cli_agent::CLIAgent>,
    remote: bool,
    size: f32,
    dark_rail: bool,
) -> gpui::Div {
    use crate::ui::sidebar_panes::{
        CARD_BORDER, CARD_DOUBLE_MIN, CARD_FRAME_INSET, CARD_FRAME_PAD, CARD_OUTER_BORDER,
        STACK_ASPECT, STACK_RADIUS, card_frame_gutter, card_glyph_needs_lift, card_inner_edge,
        card_inner_shadows, card_outer_edge, card_outer_shadows, card_paint, card_plate_fill,
    };
    use gpui::prelude::*;

    let paint = card_paint(agent, dark_rail);
    let inner_edge = card_inner_edge(paint.field, dark_rail);
    // The same 6:5 plate height as the sidebar's 24×20 front card, rounded to a
    // whole pixel so both marks keep one aspect ratio at every size.
    let plate_h = (size * STACK_ASPECT).round();
    let plate_radius = size * STACK_RADIUS;
    let double = size >= CARD_DOUBLE_MIN;
    let frame_inset = if double { CARD_FRAME_INSET } else { 0. };
    let inner_w = (size - 2. * frame_inset).max(1.);
    let inner_h = (plate_h - 2. * frame_inset).max(1.);
    let inner_radius = (plate_radius - frame_inset).max(1.5);
    let build_glyph = |color: gpui::Hsla| match agent {
        Some(agent) => gpui_component::Icon::empty()
            .path(agent.icon_path())
            .flex_none()
            .size(gpui::px(inner_w))
            .text_color(color)
            .transform(
                gpui::Transformation::scale(gpui::size(paint.mark, paint.mark)).with_translation(
                    gpui::point(
                        gpui::px(inner_w * paint.nudge.0),
                        gpui::px(inner_w * paint.nudge.1),
                    ),
                ),
            )
            .into_any_element(),
        None if remote => gpui::svg()
            .path("icons/machine-remote.svg")
            .flex_none()
            .size(gpui::px(inner_h * 0.68))
            .text_color(color)
            .into_any_element(),
        // The shell has the terminal card's own chevron, fitted to the inner
        // plate's height and centred horizontally inside the 6:5 frame.
        None => gpui_component::Icon::empty()
            .path("icons/tty7-terminal-card.svg")
            .flex_none()
            .size(gpui::px(inner_h))
            .text_color(color)
            .into_any_element(),
    };
    let glyph = build_glyph(gpui::rgb(paint.ink).into());
    let glyph_shadow = (double && card_glyph_needs_lift(paint.field)).then(|| {
        let shadow_ink = gpui::black().opacity(if dark_rail { 0.14 } else { 0.08 });
        gpui::div()
            .absolute()
            .inset_0()
            .top(gpui::px(0.5))
            .flex()
            .items_center()
            .justify_center()
            .child(build_glyph(shadow_ink))
    });
    let mut inner_plate = gpui::div()
        .relative()
        .w_full()
        .h_full()
        .rounded(gpui::px(inner_radius))
        .bg(card_plate_fill(paint.field))
        .border(gpui::px(CARD_BORDER))
        .border_color(inner_edge);
    if double {
        inner_plate = inner_plate.shadow(card_inner_shadows(paint.field, dark_rail));
    }
    let inner_plate = inner_plate
        .children(glyph_shadow)
        .child(
            gpui::div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(glyph),
        );
    if !double {
        return gpui::div()
            .relative()
            .flex_none()
            .w(gpui::px(size))
            .h(gpui::px(plate_h))
            .child(inner_plate);
    }
    gpui::div()
        .relative()
        .flex_none()
        .w(gpui::px(size))
        .h(gpui::px(plate_h))
        .p(gpui::px(CARD_FRAME_PAD))
        .rounded(gpui::px(plate_radius))
        .bg(card_frame_gutter(dark_rail))
        .border(gpui::px(CARD_OUTER_BORDER))
        .border_color(card_outer_edge(dark_rail))
        .shadow(card_outer_shadows(dark_rail))
        .child(inner_plate)
}

/// The RECENT row's "how long ago" column: the demo's compact mono stamps
/// (`12m`, `1d`), one step coarser per range. Symbols, not localized words —
/// the row's time is a micro-label, and the ladder's units (m/h/d/w/mo) are
/// the ones the demo itself uses. Zero or a future stamp means "now".
pub(crate) fn compact_time_ago(now: u64, then: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    const WEEK: u64 = 7 * DAY;
    const MONTH: u64 = 30 * DAY;
    if then == 0 || now <= then {
        return "now".to_string();
    }
    let secs = now - then;
    match secs {
        s if s < MINUTE => "now".to_string(),
        s if s < HOUR => format!("{}m", s / MINUTE),
        s if s < DAY => format!("{}h", s / HOUR),
        s if s < WEEK => format!("{}d", s / DAY),
        s if s < MONTH => format!("{}w", s / WEEK),
        s => format!("{}mo", s / MONTH),
    }
}

#[cfg(test)]
mod tests {
    use super::compact_time_ago;

    #[test]
    fn compact_stamps_step_one_unit_coarser_per_range() {
        assert_eq!(compact_time_ago(100, 0), "now");
        assert_eq!(compact_time_ago(100, 100), "now");
        assert_eq!(compact_time_ago(100, 130), "now");
        assert_eq!(compact_time_ago(1000, 400), "10m");
        assert_eq!(compact_time_ago(4000, 400), "1h");
        assert_eq!(compact_time_ago(200_000, 400), "2d");
        assert_eq!(compact_time_ago(1_300_000, 400), "2w");
        assert_eq!(compact_time_ago(6_000_000, 400), "2mo");
    }
}
