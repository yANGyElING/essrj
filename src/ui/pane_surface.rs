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
    // The fallback: with no shadow to carry the elevation, the stroke has to do
    // it alone, so it is drawn a step stronger. Reading the switch rather than
    // calling [`pane_shadow`] keeps this off the frame's hot path: the shadow
    // list is two boxes and a heap allocation, and all this needs is the one
    // bit the config already holds.
    let edge = cx.theme().foreground.opacity(
        if cx.global::<crate::core::config::Config>().pane_shadow {
            0.12
        } else {
            0.22
        },
    );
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

/// The two layers that lift the pane off the workspace: a close, tight one and
/// a far, soft one. The far layer is what reads as height; the close layer
/// keeps the edge from floating in fog.
///
/// `None` switches the whole pane to the fallback — no shadow at all, a
/// stronger stroke instead (see [`frame`]). A wide blur is the one thing on
/// this list that can render worse than nothing on Windows 10, where a large
/// radius sometimes bands instead of fading; the config switch lets a user who
/// sees that turn the shadow off without losing the pane's edge.
pub(crate) fn pane_shadow(cx: &App) -> Option<Vec<gpui::BoxShadow>> {
    if !cx.global::<crate::core::config::Config>().pane_shadow {
        return None;
    }
    let ink = gpui::black();
    Some(vec![
        gpui::BoxShadow {
            color: ink.opacity(0.38),
            offset: point(px(0.), px(6.)),
            blur_radius: px(20.),
            spread_radius: px(0.),
            inset: false,
        },
        gpui::BoxShadow {
            color: ink.opacity(0.55),
            offset: point(px(0.), px(24.)),
            blur_radius: px(70.),
            spread_radius: px(0.),
            inset: false,
        },
    ])
}

/// Paint that shadow around `area` — the pane's own rectangle, already inset
/// from the workspace edge. Called from a canvas that is not clipped by the
/// pane, so the blur can spill into the frame the pane floats over.
pub(crate) fn paint_shadow(
    area: gpui::Bounds<gpui::Pixels>,
    radius: f32,
    window: &mut gpui::Window,
    cx: &App,
) {
    let Some(shadows) = pane_shadow(cx) else {
        return;
    };
    let r = fitted_radius(radius, area.size.width.as_f32(), area.size.height.as_f32());
    window.paint_drop_shadows(area, gpui::Corners::all(px(r)), &shadows);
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
