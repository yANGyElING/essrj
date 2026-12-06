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

/// The ink a brand field fades to when its pane is not the one in hand: the
/// demo's neutral disc, white glyph kept for contrast.

/// The tile a session row leads with: the agent's brand field when one is
/// driving the pane, a remote mark for an SSH pane, and the plain prompt
/// otherwise.
pub(crate) fn session_icon(
    agent: Option<crate::core::cli_agent::CLIAgent>,
    remote: bool,
    size: f32,
    family: gpui::SharedString,
    ink: gpui::Hsla,
) -> gpui::Div {
    session_icon_shaded(agent, remote, size, family, ink, false)
}

/// Same geometry as [`session_icon`]. `shaded` is retained for callers that
/// still name the old state; the active pane is marked by the blue border, so
/// the brand plate never washes out.
pub(crate) fn session_icon_shaded(
    agent: Option<crate::core::cli_agent::CLIAgent>,
    remote: bool,
    size: f32,
    family: gpui::SharedString,
    ink: gpui::Hsla,
    _shaded: bool,
) -> gpui::Div {
    use gpui::prelude::*;

    let glyph = size * 0.54;
    // A label, not a square: the same 16×15 optical box the sidebar's front
    // card uses, so the pane title and the session row read as one shape.
    let plate_w = size;
    let plate_h = size * crate::ui::sidebar_panes::STACK_ASPECT;
    gpui::div()
        .flex()
        .items_center()
        .justify_center()
        .w(gpui::px(plate_w))
        .h(gpui::px(plate_h))
        // The same rounded plate as the session stack's cards, not a disc:
        // the pane header's mark and the sidebar's front card name the same
        // pane and should not draw it as two different shapes.
        .rounded(gpui::px(size * crate::ui::sidebar_panes::STACK_RADIUS))
        .when_some(agent, |disc, agent| {
            // The blue border is the only active marker. Every pane keeps its
            // brand field at full strength so a split stays legible.
            let (plate, ink) = crate::ui::presets::agent_plate(agent);
            let field = gpui::Hsla::from(gpui::rgb(plate));
            let glyph_ink = gpui::Hsla::from(gpui::rgb(ink));
            disc.bg(field).child(
                gpui::svg()
                    .path(agent.icon_path())
                    .size(gpui::px(glyph))
                    .text_color(glyph_ink),
            )
        })
        .when(agent.is_none(), |disc| {
            if remote {
                disc.child(
                    gpui::svg()
                        .path("icons/machine-remote.svg")
                        .size(gpui::px(glyph))
                        .text_color(ink),
                )
            } else {
                disc.child(
                    gpui::div()
                        .font_family(family)
                        .text_size(gpui::px(glyph))
                        .text_color(ink)
                        .child(">_"),
                )
            }
        })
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
