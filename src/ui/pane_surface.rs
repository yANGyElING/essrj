//! Paint workspace *around* the terminal, never over its transparent background.
//! Keeping the centre untouched preserves wallpaper coordinates, gradients and
//! material opacity instead of stacking a second background under each pane.
use gpui::{App, Bounds, Hsla, PathBuilder, Pixels, Window, canvas, point, prelude::*, px};

pub(crate) fn corners(color: Hsla) -> gpui::AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| paint_corners(bounds, color, window),
    )
    .absolute()
    .size_full()
    .into_any_element()
}

fn paint_corners(bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let radius = crate::ui::pane_header::RADIUS
        .min(bounds.size.width.as_f32() / 2.)
        .min(bounds.size.height.as_f32() / 2.);
    if radius <= 0. {
        return;
    }
    // Four square-minus-quarter-disc wedges. Content is inset beyond these
    // arcs because GPUI's overflow mask only clips rectangularly.
    for (x, y, sx, sy) in [
        (bounds.left(), bounds.top(), 1., 1.),
        (bounds.right(), bounds.top(), -1., 1.),
        (bounds.right(), bounds.bottom(), -1., -1.),
        (bounds.left(), bounds.bottom(), 1., -1.),
    ] {
        let p = |dx, dy| point(x + px(dx * sx), y + px(dy * sy));
        let mut path = PathBuilder::fill();
        path.move_to(p(0., 0.));
        path.line_to(p(radius, 0.));
        // Standard cubic approximation of a quarter circle, centred at (r,r).
        let k = radius * (1. - 0.552_284_8);
        path.cubic_bezier_to(p(0., radius), p(k, 0.), p(0., k));
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
    }
}

pub(crate) fn workspace_color(cx: &App) -> Hsla {
    crate::ui::theme::workspace_surface_color(cx)
}
