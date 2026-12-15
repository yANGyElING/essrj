//! Pane decoration leaves terminal geometry and translucent backgrounds intact.
use gpui::{
    App, BorderStyle, Hsla, PathBuilder, Styled as _, canvas, div, point, prelude::*, px, quad,
};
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
        crate::core::config::TabBarPosition::Top => 10.,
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
pub(crate) fn backdrop(inactive: f32, cx: &App) -> impl IntoElement {
    let radius = radius(cx);
    let base = workspace_color(cx);
    let tint = (inactive > 0.001).then(|| inactive_tint(cx).opacity(inactive));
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

/// Paint the focused pane's border and an outward glow in workspace space.
///
/// The ring used to live inside the pane, but the pane clips its own overflow
/// so any glow spilling past the border was cut off. Painting here — in a
/// workspace canvas above the pane elements — lets the border sit on the pane's
/// edge and the glow halo spread into the workspace frame around it.
pub(crate) fn paint_focus_ring(
    pane_bounds: gpui::Bounds<gpui::Pixels>,
    ink: super::pane_focus::FocusInk,
    accent: gpui::Hsla,
    pane_radius: f32,
    window: &mut gpui::Window,
) {
    if ink.opacity <= 0. || pane_bounds.size.width <= px(0.) || pane_bounds.size.height <= px(0.) {
        return;
    }
    // Apply the scale animation inset.
    let inset_x = (pane_bounds.size.width * ((1. - ink.scale) / 2.)).min(px(3.));
    let inset_y = (pane_bounds.size.height * ((1. - ink.scale) / 2.)).min(px(3.));
    let ring = gpui::Bounds {
        origin: point(
            pane_bounds.origin.x + inset_x,
            pane_bounds.origin.y + inset_y,
        ),
        size: gpui::size(
            pane_bounds.size.width - inset_x * 2.,
            pane_bounds.size.height - inset_y * 2.,
        ),
    };
    let r = fitted_radius(
        pane_radius,
        ring.size.width.as_f32(),
        ring.size.height.as_f32(),
    );

    // Pixel-snap the focus ring to device pixels so the hairline stays crisp
    // without fuzzy subpixel anti-aliasing or a wide diffuse halo.
    let scale = window.scale_factor().max(1.);
    let snap = |v: f32| (v * scale).round() / scale;
    let ring = gpui::Bounds {
        origin: point(px(snap(ring.origin.x.as_f32())), px(snap(ring.origin.y.as_f32()))),
        size: gpui::size(
            px(snap(ring.size.width.as_f32())),
            px(snap(ring.size.height.as_f32())),
        ),
    };
    let stroke = px((1. / scale).max(0.75));
    window.paint_quad(quad(
        ring,
        px(r),
        gpui::transparent_black(),
        stroke,
        accent.opacity(0.85 * ink.opacity),
        BorderStyle::Solid,
    ));
}

pub(crate) fn frame(cx: &App) -> impl IntoElement {
    frame_with_bottom(cx, true)
}

/// The right-hand aside shares the pane surface's top and side boundary, but
/// its bottom meets the window edge directly. Keeping this variant here makes
/// that contract explicit instead of making the panel approximate the pane
/// frame with a different border token.
pub(crate) fn frame_without_bottom(cx: &App) -> impl IntoElement {
    frame_with_bottom(cx, false)
}

fn frame_with_bottom(cx: &App, bottom: bool) -> impl IntoElement {
    let radius = radius(cx);
    // Crisp hairline boundary aligned to physical pixels so the terminal frame
    // stays thin and sharp on every DPI instead of blurring across pixel rows.
    let edge = cx.theme().foreground.opacity(if cx.theme().is_dark() {
        0.18
    } else {
        0.16
    });
    if bottom {
        canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let scale = window.scale_factor().max(1.);
                let snap = |v: f32| (v * scale).round() / scale;
                let snapped = gpui::Bounds {
                    origin: point(
                        px(snap(bounds.origin.x.as_f32())),
                        px(snap(bounds.origin.y.as_f32())),
                    ),
                    size: gpui::size(
                        px(snap(bounds.size.width.as_f32())),
                        px(snap(bounds.size.height.as_f32())),
                    ),
                };
                let r = fitted_radius(
                    radius,
                    snapped.size.width.as_f32(),
                    snapped.size.height.as_f32(),
                );
                let hairline = px((1. / scale).max(0.5));
                window.paint_quad(quad(
                    snapped,
                    px(r),
                    gpui::transparent_black(),
                    hairline,
                    edge,
                    BorderStyle::Solid,
                ));
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    } else {
        // The aside meets the bottom of the window. Its top and side strokes
        // still define the surface, while a bottom stroke would read as the
        // very shadow band the terminal workspace no longer has.
        div()
            .absolute()
            .inset_0()
            .rounded_tl(px(radius))
            .rounded_tr(px(radius))
            .border_t_1()
            .border_l_1()
            .border_r_1()
            .border_color(edge)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn decoration_radius_tracks_layout_and_fits_small_panes() {
        use crate::core::config::TabBarPosition;
        assert_eq!(super::pane_radius(TabBarPosition::Left), 10.);
        assert_eq!(super::pane_radius(TabBarPosition::Top), 10.);
        assert_eq!(super::fitted_radius(10., 100., 80.), 10.);
        assert_eq!(super::fitted_radius(10., 12., 80.), 6.);
        assert_eq!(super::fitted_radius(10., 100., 8.), 4.);
        assert_eq!(super::fitted_radius(10., 0., 0.), 0.);
    }

    #[test]
    fn inactive_background_keeps_the_window_visible() {
        let tint: gpui::Hsla = gpui::rgb(0xffffff).into();
        assert_eq!(tint.opacity(0.035).a, 0.035);
    }
}
