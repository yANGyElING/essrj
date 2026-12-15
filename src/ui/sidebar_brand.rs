use gpui::{AnyElement, Hsla, SharedString, div, prelude::*, px, rgb};
use gpui_component::Icon;

use crate::core::cli_agent::CLIAgent;
use crate::ui::sidebar_panes::{
    CARD_BORDER, CARD_DOUBLE_MIN, CARD_FRAME_INSET, CARD_FRAME_PAD, CARD_OUTER_BORDER,
    STACK_ASPECT, STACK_RADIUS, card_frame_gutter, card_glyph_needs_lift, card_inner_edge,
    card_inner_shadows, card_outer_edge, card_outer_shadows, card_plate_fill,
};
use tty7_core::core::agent_provider::PROVIDER_ICONS;

/// Official brand plate (background fill, glyph ink) tuned for dark and light
/// surfaces so every provider carries authentic brand identity in both modes.
pub(crate) fn provider_brand_plate(key: &str, dark: bool) -> Option<(u32, u32)> {
    match key.trim() {
        "claude" => Some((0xD97757, 0xFFF4EC)),
        "openai" => Some(if dark {
            (0x23262D, 0xF5F6F8)
        } else {
            (0xFFFFFF, 0x0D0E12)
        }),
        "gemini" => Some(if dark {
            (0x1C2742, 0x7BAEFF)
        } else {
            (0xEBF3FF, 0x1A73E8)
        }),
        "deepseek" => Some(if dark {
            (0x4D6BFE, 0xFFFFFF)
        } else {
            (0xEDF1FF, 0x4D6BFE)
        }),
        "qwen" => Some(if dark {
            (0x6355E8, 0xFFFFFF)
        } else {
            (0xF0EEFF, 0x5B46E8)
        }),
        "kimi" => Some(if dark {
            (0x1E212B, 0xF4F6FB)
        } else {
            (0xFFFFFF, 0x101218)
        }),
        "grok" => Some(if dark {
            (0x22242B, 0xF5F6F8)
        } else {
            (0xFFFFFF, 0x111216)
        }),
        "zhipu" => Some(if dark {
            (0x2E5CFF, 0xFFFFFF)
        } else {
            (0xEBF0FF, 0x2552F5)
        }),
        "pi" => Some(if dark {
            (0x26272C, 0xF4F4F2)
        } else {
            (0xF4F4F2, 0x111214)
        }),
        _ => None,
    }
}

/// Renders a provider icon using the exact Rex-style two-layer 6:5 landscape
/// brand card shared by sidebar session tabs, so the model switcher, dropdown
/// headers and provider settings match the tab rail visually.
pub(crate) fn provider_rex_card(
    key: &str,
    fallback_mark: &str,
    size: f32,
    dark: bool,
) -> gpui::Div {
    let key = key.trim();
    let known = !key.is_empty() && PROVIDER_ICONS.iter().any(|(k, _)| *k == key);
    let agent = known
        .then(|| {
            CLIAgent::ALL
                .into_iter()
                .find(|agent| agent.brand_key() == Some(key))
        })
        .flatten();
    let (field, ink) = if known {
        provider_brand_plate(key, dark).unwrap_or_else(|| match agent {
            Some(agent) => crate::ui::presets::agent_plate_on(agent, dark),
            None if dark => (0x26272C, 0xF4F4F2),
            None => (0xF4F4F2, 0x111214),
        })
    } else if dark {
        (0x26282E, 0xF3F3F1)
    } else {
        (0xF2F2F0, 0x141518)
    };

    let plate_h = (size * STACK_ASPECT).round();
    let plate_radius = size * STACK_RADIUS;
    let double = size >= CARD_DOUBLE_MIN;
    let frame_inset = if double { CARD_FRAME_INSET } else { 0. };
    let inner_w = (size - 2. * frame_inset).max(1.);
    let inner_h = (plate_h - 2. * frame_inset).max(1.);
    let inner_radius = (plate_radius - frame_inset).max(1.5);
    let inner_edge = card_inner_edge(field, dark);

    let glyph_ratio = match key {
        "pi" => 0.48,
        "claude" | "openai" => 0.60,
        _ => 0.62,
    };
    let glyph_side = inner_h.min(inner_w) * glyph_ratio / STACK_ASPECT;
    let glyph_side = glyph_side.min(inner_h * 0.82).min(inner_w * 0.78);
    let mono_size = (inner_h * 0.50).clamp(8., 13.);

    let build_glyph = |color: Hsla| -> AnyElement {
        if known {
            Icon::empty()
                .path(SharedString::from(format!("icons/agents/{key}.svg")))
                .flex_none()
                .size(px(glyph_side))
                .text_color(color)
                .into_any_element()
        } else {
            div()
                .font_family("Consolas")
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_size(px(mono_size))
                .line_height(px(mono_size))
                .text_color(color)
                .child(fallback_mark.to_string())
                .into_any_element()
        }
    };

    let glyph = build_glyph(rgb(ink).into());
    let glyph_shadow = (double && known && card_glyph_needs_lift(field)).then(|| {
        let shadow_ink = gpui::black().opacity(if dark { 0.14 } else { 0.08 });
        div()
            .absolute()
            .inset_0()
            .top(px(0.5))
            .flex()
            .items_center()
            .justify_center()
            .child(build_glyph(shadow_ink))
    });

    let mut inner_plate = div()
        .relative()
        .w_full()
        .h_full()
        .rounded(px(inner_radius))
        .bg(card_plate_fill(field))
        .border(px(CARD_BORDER))
        .border_color(inner_edge);
    if double {
        inner_plate = inner_plate.shadow(card_inner_shadows(field, dark));
    }
    let inner_plate = inner_plate.children(glyph_shadow).child(
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .child(glyph),
    );

    if !double {
        return div()
            .relative()
            .flex_none()
            .w(px(size))
            .h(px(plate_h))
            .child(inner_plate);
    }

    div()
        .relative()
        .flex_none()
        .w(px(size))
        .h(px(plate_h))
        .p(px(CARD_FRAME_PAD))
        .rounded(px(plate_radius))
        .bg(card_frame_gutter(dark))
        .border(px(CARD_OUTER_BORDER))
        .border_color(card_outer_edge(dark))
        .shadow(card_outer_shadows(dark))
        .child(inner_plate)
}

/// A provider's brand mark for the sidebar model switcher and dropdown headers,
/// painted as the same Rex-style 6:5 brand card used on sidebar tabs.
/// Returns `None` for an empty or unknown key so callers fall back to a monogram.
pub(crate) fn provider_brand_mark(
    key: &str,
    size: f32,
    surface: Hsla,
    _edge: Hsla,
) -> Option<AnyElement> {
    let key = key.trim();
    if !PROVIDER_ICONS.iter().any(|(k, _)| *k == key) {
        return None;
    }
    let dark = crate::ui::presets::surface_is_dark(surface);
    Some(provider_rex_card(key, "", size, dark).into_any_element())
}
