use gpui::{AnyElement, Hsla, div, prelude::*, px};
use gpui_component::Icon;

use crate::core::cli_agent::CLIAgent;
use tty7_core::core::agent_provider::PROVIDER_ICONS;

/// The plate a provider without a CLI agent of its own (OpenAI, DeepSeek,
/// Zhipu) sits on: the same neutral card Codex and Grok turn over to, so it
/// follows the theme exactly as the tab avatars do.
const NEUTRAL_LIGHT: (u32, u32) = (0xF4F4F2, 0x111214);
const NEUTRAL_DARK: (u32, u32) = (0x26272C, 0xF4F4F2);

/// A provider's brand mark, painted the way the tab strip paints an agent:
/// a disc in the brand's plate with the mark as a single-colour mask in its
/// ink. The SVG's own fills are ignored, so the model switcher and the tabs
/// can never disagree about what colour a vendor is.
///
/// `surface` is the background the disc sits on (it decides light or dark and
/// whether the disc needs a hairline); `edge` is that hairline's colour.
/// `None` for an empty or unknown key, so the caller falls back to the
/// monogram.
pub(crate) fn provider_brand_mark(
    key: &str,
    size: f32,
    surface: Hsla,
    edge: Hsla,
) -> Option<AnyElement> {
    let key = key.trim();
    if !PROVIDER_ICONS.iter().any(|(k, _)| *k == key) {
        return None;
    }
    let dark = crate::ui::presets::surface_is_dark(surface);
    let agent = CLIAgent::ALL
        .into_iter()
        .find(|agent| agent.brand_key() == Some(key));
    let (fill, ink) = match agent {
        Some(agent) => crate::ui::presets::agent_plate_on(agent, dark),
        None if dark => NEUTRAL_DARK,
        None => NEUTRAL_LIGHT,
    };
    // Same glyph share as the tab avatar: Pi's dense block takes less.
    let glyph = if agent == Some(CLIAgent::Pi) { 0.55 } else { 0.69 };
    Some(
        div()
            .flex_shrink_0()
            .size(px(size))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(gpui::rgb(fill))
            .when(crate::ui::presets::needs_edge(fill, surface), |d| {
                d.border_1().border_color(edge)
            })
            .child(
                Icon::empty()
                    .path(format!("icons/agents/{key}.svg"))
                    .size(px(size * glyph))
                    .text_color(gpui::rgb(ink)),
            )
            .into_any_element(),
    )
}
