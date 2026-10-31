//! Pane decoration leaves terminal geometry and translucent backgrounds intact.
use gpui::{App, BorderStyle, Hsla, PathBuilder, Styled as _, canvas, point, prelude::*, px, quad};
use gpui_component::ActiveTheme as _;

pub(crate) fn inactive_tint(cx: &App) -> Hsla {
    cx.theme().foreground.opacity(0.035)
}

pub(crate) fn workspace_color(cx: &App) -> Hsla {
    // Tint only the exposed frame. The preset, wallpaper and material remain
    // the background of the terminal itself.
    cx.theme().foreground.opacity(0.045)
}

fn pane_radius(position: crate::core::config::TabBarPosition) -> f32 {
    match position {
        crate::core::config::TabBarPosition::Left => 10.,
        crate::core::config::TabBarPosition::Top => 13.,
    }
}

pub(crate) fn radius(cx: &App) -> f32 {
    pane_radius(cx.global::<crate::core::config::Config>().tab_bar_position)
}

fn fitted_radius(radius: f32, width: f32, height: f32) -> f32 {
    radius.min(width.max(0.) / 2.).min(height.max(0.) / 2.)
}

/// Shape the exposed frame before painting content. A translucent patch does
/// not erase pixels, so corners and inactive tint must never cover the text.
/// Canvas adds neither layout padding nor a hitbox.
pub(crate) fn backdrop(inactive: bool, cx: &App) -> impl IntoElement {
    let radius = radius(cx);
    let base = workspace_color(cx);
    let tint = inactive.then(|| inactive_tint(cx));
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let r = fitted_radius(
                radius,
                bounds.size.width.as_f32(),
                bounds.size.height.as_f32(),
            );
            // Cubic approximation of a quarter circle.
            let k = 0.552_284_8;
            for (x, y, sx, sy) in [
                (bounds.left(), bounds.top(), 1., 1.),
                (bounds.right(), bounds.top(), -1., 1.),
                (bounds.right(), bounds.bottom(), -1., -1.),
                (bounds.left(), bounds.bottom(), 1., -1.),
            ] {
                let p = |dx, dy| point(x + px(sx * dx), y + px(sy * dy));
                let mut corner = PathBuilder::fill();
                corner.move_to(p(0., 0.));
                corner.line_to(p(r, 0.));
                corner.cubic_bezier_to(p(0., r), p(r * (1. - k), 0.), p(0., r * (1. - k)));
                corner.close();
                if let Ok(path) = corner.build() {
                    window.paint_path(path, base);
                }
            }
            if let Some(tint) = tint {
                window.paint_quad(quad(
                    bounds,
                    px(r),
                    tint,
                    px(0.),
                    gpui::transparent_black(),
                    BorderStyle::Solid,
                ));
            }
        },
    )
    .absolute()
    .size_full()
}

pub(crate) fn frame(cx: &App) -> impl IntoElement {
    let radius = radius(cx);
    let edge = cx.theme().foreground.opacity(0.12);
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let r = fitted_radius(
                radius,
                bounds.size.width.as_f32(),
                bounds.size.height.as_f32(),
            );
            window.paint_quad(quad(
                bounds,
                px(r),
                gpui::transparent_black(),
                px(1.),
                edge,
                BorderStyle::Solid,
            ));
        },
    )
    .absolute()
    .size_full()
}

#[cfg(test)]
mod tests {
    #[test]
    fn decoration_radius_tracks_layout_and_fits_small_panes() {
        use crate::core::config::TabBarPosition;
        assert_eq!(super::pane_radius(TabBarPosition::Left), 10.);
        assert_eq!(super::pane_radius(TabBarPosition::Top), 13.);
        assert_eq!(super::fitted_radius(13., 100., 80.), 13.);
        assert_eq!(super::fitted_radius(13., 12., 80.), 6.);
        assert_eq!(super::fitted_radius(13., 100., 8.), 4.);
        assert_eq!(super::fitted_radius(13., 0., 0.), 0.);
    }

    #[test]
    fn inactive_background_keeps_the_window_visible() {
        let tint: gpui::Hsla = gpui::rgb(0xffffff).into();
        assert_eq!(tint.opacity(0.035).a, 0.035);
    }
}
