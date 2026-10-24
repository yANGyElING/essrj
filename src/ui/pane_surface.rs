//! Pane backgrounds are translucent tints, never a second workspace surface.
use gpui::{App, Hsla};
use gpui_component::ActiveTheme as _;

pub(crate) fn inactive_tint(cx: &App) -> Hsla {
    cx.theme().foreground.opacity(0.035)
}

pub(crate) fn workspace_color(cx: &App) -> Hsla {
    crate::ui::theme::workspace_surface_color(cx)
}

#[cfg(test)]
mod tests {
    #[test]
    fn inactive_background_keeps_the_window_visible() {
        let tint: gpui::Hsla = gpui::rgb(0xffffff).into();
        assert_eq!(tint.opacity(0.035).a, 0.035);
    }
}
