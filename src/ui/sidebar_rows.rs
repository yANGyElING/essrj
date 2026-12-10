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
    pub(crate) const LIST_PAD: f32 = 6.;
    /// Horizontal padding on the row itself.
    pub(crate) const ROW_PAD: f32 = 6.;
    /// `gap_2` between the row's children.
    pub(crate) const GAP: f32 = 8.;
}

/// The tile a session row leads with, drawn with the same brand paint,
/// optical aspect and hairline as the sidebar's front card. The pane header
/// uses this too, so one pane never has two different marks.
pub(crate) fn session_icon_shaded(
    agent: Option<crate::core::cli_agent::CLIAgent>,
    remote: bool,
    size: f32,
    dark_rail: bool,
) -> gpui::Div {
    use gpui::prelude::*;

    let paint = crate::ui::sidebar_panes::card_paint(agent, dark_rail);
    let edge = crate::ui::sidebar_panes::card_edge(paint.field, dark_rail);
    // The same plate height as the sidebar's 22px front card, rounded to a
    // whole pixel so both marks keep one aspect ratio at every size.
    let plate_h = (size * crate::ui::sidebar_panes::STACK_ASPECT).round();
    let plate_radius = size * crate::ui::sidebar_panes::STACK_RADIUS;
    let glyph = match agent {
        Some(agent) => gpui_component::Icon::empty()
            .path(agent.icon_path())
            .flex_none()
            .size(gpui::px(size))
            .text_color(gpui::rgb(paint.ink))
            .transform(
                gpui::Transformation::scale(gpui::size(paint.mark, paint.mark)).with_translation(
                    gpui::point(
                        gpui::px(size * paint.nudge.0),
                        gpui::px(size * paint.nudge.1),
                    ),
                ),
            )
            .into_any_element(),
        None if remote => gpui::svg()
            .path("icons/machine-remote.svg")
            .flex_none()
            .size(gpui::px(size * 0.58))
            .text_color(gpui::rgb(paint.ink))
            .into_any_element(),
        // The shell has the terminal card's own chevron, exactly as the rail
        // draws an agent-less session.
        None => gpui_component::Icon::empty()
            .path("icons/tty7-terminal-card.svg")
            .flex_none()
            .size(gpui::px(size))
            .text_color(gpui::rgb(paint.ink))
            .into_any_element(),
    };
    gpui::div()
        .relative()
        .flex_none()
        .w(gpui::px(size))
        .h(gpui::px(plate_h))
        .rounded(gpui::px(plate_radius))
        .bg(gpui::rgb(paint.field))
        .border(gpui::px(crate::ui::sidebar_panes::CARD_BORDER))
        .when_some(edge, |plate, edge| plate.border_color(gpui::rgb(edge)))
        .child(
            gpui::div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(glyph),
        )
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
