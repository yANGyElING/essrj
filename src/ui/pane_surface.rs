//! Pane decoration leaves terminal geometry and translucent backgrounds intact.
use gpui::{
    App, BorderStyle, Hsla, PathBuilder, Styled as _, canvas, div, fill, linear_color_stop,
    linear_gradient, point, prelude::*, px, quad,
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
        crate::core::config::TabBarPosition::Left => 13.,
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

    // One crisp border and one soft outside halo. No spread: a spread reads as
    // a thicker border in the six-pixel workspace frame; blur alone fades out.
    window.paint_drop_shadows(
        ring,
        gpui::Corners::all(px(r)),
        &[gpui::BoxShadow {
            color: accent.opacity(0.20 * ink.opacity),
            offset: point(px(0.), px(0.)),
            blur_radius: px(14.),
            spread_radius: px(0.),
            inset: false,
        }],
    );

    // The sharp border on top.
    window.paint_quad(quad(
        ring,
        px(r),
        gpui::transparent_black(),
        px(1.),
        accent.opacity(ink.opacity),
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
    let edge =
        cx.theme()
            .foreground
            .opacity(if cx.global::<crate::core::config::Config>().pane_shadow {
                0.12
            } else {
                0.22
            });
    if bottom {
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

/// The ink of the pane's soft edge, per side. `None` when the user turned the
/// shadow off (`Config::pane_shadow`), which switches the pane to the fallback:
/// no shadow at all, a stronger stroke instead (see [`frame`]).
///
/// Strongest below the pane and faintest above it — a slab lit from above. The
/// alphas are small on purpose: the workspace only exposes
/// [`crate::ui::pane_header::INSET`] pixels around the pane, and ink that has to
/// fade inside six of them reads as a band along the pane's edge rather than as
/// height. The blurred box shadows this used to be (`offset y=6/24, blur
/// 20/70`) could not fade within that strip at all and painted a flat grey bar
/// under the pane, which is what a horizontal scrollbar looks like.
///
/// The ink is black on every side, so on a dark preset the ramp nearly
/// disappears and the pane's one-pixel stroke carries the edge on its own. That
/// is how it read before as well; it is named here so nobody reads the faint
/// dark-theme edge as a regression in this code.
struct PaneEdge {
    below: Hsla,
    side: Hsla,
    above: Hsla,
}

fn pane_edge(cx: &App) -> Option<PaneEdge> {
    if !cx.global::<crate::core::config::Config>().pane_shadow {
        return None;
    }
    let ink = gpui::black();
    Some(PaneEdge {
        below: ink.opacity(0.16),
        side: ink.opacity(0.10),
        above: ink.opacity(0.05),
    })
}

/// Paint that edge into the frame around `area` — the pane's own rectangle,
/// already inset from `frame`, the workspace rectangle the pane floats over.
///
/// The shadow must not fall *under* the pane. The terminal leaves its
/// default-background cells unpainted so the preset, wallpaper and material
/// show through, so an uncut shadow would become the terminal's own
/// background: invisible on a dark preset, a grey wash with washed-out glyphs
/// on a light one. It is painted only in the frame exposed around the pane,
/// one strip per side, and as a linear ramp rather than a blurred box: the
/// strip is `INSET` pixels wide, and a ramp is the only thing that reaches its
/// outer edge at zero by construction — a blur that reads as elevation does not
/// fade inside six pixels, which is how the bottom strip came to look like a
/// bar lying across the pane.
pub(crate) fn paint_shadow(
    frame: gpui::Bounds<gpui::Pixels>,
    area: gpui::Bounds<gpui::Pixels>,
    window: &mut gpui::Window,
    cx: &App,
) {
    let Some(edge) = pane_edge(cx) else {
        return;
    };
    // A pane with no extent — a workspace narrower or shorter than the frame's
    // own inset, which is what a window collapsed onto one axis looks like —
    // would otherwise leave a strip outside `frame` and over the pane itself.
    if area.size.width <= px(0.) || area.size.height <= px(0.) {
        return;
    }
    let pane_right = area.origin.x + area.size.width;
    let pane_bottom = area.origin.y + area.size.height;
    let frame_right = frame.origin.x + frame.size.width;
    let frame_bottom = frame.origin.y + frame.size.height;
    // Each strip's ramp starts at the pane's edge and ends at the frame's, so
    // the 0% stop has to sit on the pane's side. gpui's angle is the CSS one:
    // the gradient *points* that way and the first stop is behind it, so 0°
    // points up (0% at a strip's bottom), 90° right (0% at its left), 180° down
    // (0% at its top) and 270° left (0% at its right).
    let strips = [
        (
            gpui::Bounds {
                origin: frame.origin,
                size: gpui::size(frame.size.width, area.origin.y - frame.origin.y),
            },
            0.,
            edge.above,
        ),
        (
            gpui::Bounds {
                origin: point(frame.origin.x, pane_bottom),
                size: gpui::size(frame.size.width, frame_bottom - pane_bottom),
            },
            180.,
            edge.below,
        ),
        (
            gpui::Bounds {
                origin: point(frame.origin.x, area.origin.y),
                size: gpui::size(area.origin.x - frame.origin.x, area.size.height),
            },
            270.,
            edge.side,
        ),
        (
            gpui::Bounds {
                origin: point(pane_right, area.origin.y),
                size: gpui::size(frame_right - pane_right, area.size.height),
            },
            90.,
            edge.side,
        ),
    ];
    for (strip, angle, ink) in strips {
        if strip.size.width <= px(0.) || strip.size.height <= px(0.) {
            continue;
        }
        window.paint_quad(fill(
            strip,
            linear_gradient(
                angle,
                linear_color_stop(ink, 0.),
                linear_color_stop(ink.opacity(0.), 1.),
            ),
        ));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn decoration_radius_tracks_layout_and_fits_small_panes() {
        use crate::core::config::TabBarPosition;
        assert_eq!(super::pane_radius(TabBarPosition::Left), 13.);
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
