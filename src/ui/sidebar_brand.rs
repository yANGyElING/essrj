use std::sync::Arc;

use gpui::{AnyElement, AssetSource as _, ImageFormat, img, prelude::*, px};
use gpui_component::Icon;

const MONO_BRAND_MARKS: &[&str] = &["openai", "codex", "grok", "cursor", "copilot"];

pub(crate) fn provider_brand_mark(key: &str, size: f32, dark: bool) -> Option<AnyElement> {
    if MONO_BRAND_MARKS.contains(&key) {
        return Some(
            Icon::empty()
                .path(format!("icons/agents/{key}.svg"))
                .size(px(size))
                .text_color(if dark { gpui::white() } else { gpui::black() })
                .into_any_element(),
        );
    }

    let bytes = crate::ui::assets::Assets
        .load(&format!("icons/agents/{key}.svg"))
        .ok()
        .flatten()?;
    let image = Arc::new(gpui::Image::from_bytes(ImageFormat::Svg, bytes.to_vec()));
    Some(img(image).size(px(size)).into_any_element())
}
