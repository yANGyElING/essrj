use super::model::Provider;
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::settings::SettingsSection;
use gpui::{
    AnyElement, Context, Div, Entity, Focusable as _, FontWeight, Hsla, MouseButton, SharedString,
    Stateful, Window, div, prelude::*, px, rgb,
};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme as _, Icon};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub bg: Hsla,
    pub nav: Hsla,
    pub raised: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub line: Hsla,
    pub fg: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub on: Hsla,
    pub on_fg: Hsla,
    pub ok: Hsla,
    pub danger: Hsla,
    pub segment: Hsla,
    pub segment_fg: Hsla,
    pub tile: Hsla,
    pub edge: Hsla,
    pub icon_hover: Hsla,
    pub dark: bool,
}
impl Colors {
    fn new(dark: bool) -> Self {
        let c = |dark_value, light_value| rgb(if dark { dark_value } else { light_value }).into();
        Self {
            bg: c(0x191b20, 0xfafbfc),
            nav: c(0x16181c, 0xf1f2f5),
            raised: c(0x22262c, 0xf2f3f6),
            hover: c(0x292e36, 0xeceef2),
            selected: c(0x303944, 0xe0e7ee),
            line: c(0x383e47, 0xd7dce3),
            fg: c(0xe2e5eb, 0x242931),
            muted: c(0xa5aeb9, 0x626c79),
            accent: c(0x93c1da, 0x345e7b),
            on: c(0xa9c9dc, 0x345e7b),
            on_fg: c(0x15212a, 0xfafbfc),
            ok: c(0x85bd9b, 0x28754e),
            danger: c(0xe5a3a3, 0xaa3333),
            segment: c(0x424852, 0xffffff),
            segment_fg: c(0xf0f2f5, 0x19191c),
            tile: c(0x252b34, 0xf2f5f8),
            edge: c(0x495362, 0xc9d2dc),
            icon_hover: c(0x354252, 0xe3eaf2),
            dark,
        }
    }
    pub(super) fn symbol(self, icon: &str) -> Hsla {
        rgb(match (self.dark, icon) {
            (true, "claude") => 0xffc4a5,
            (false, "claude") => 0xa0441a,
            (true, "gemini" | "deepseek" | "zhipu") => 0xadcdff,
            (false, "gemini" | "deepseek" | "zhipu") => 0x3558c3,
            (true, "qwen") => 0xe1c2ff,
            (false, "qwen") => 0x7640a5,
            (true, "kimi" | "pi") => 0x84e7c6,
            (false, "kimi" | "pi") => 0x15614c,
            (true, _) => 0xe5e5e5,
            (false, _) => 0x333333,
        })
        .into()
    }
    pub(super) fn utility_icon(self) -> Hsla {
        rgb(if self.dark { 0xb3b3b3 } else { 0x666666 }).into()
    }
    pub(super) fn icon(self, icon: &str) -> Hsla {
        rgb(match (self.dark, icon) {
            (true, "claude") => 0xedb296,
            (false, "claude") => 0x9c4a2d,
            (true, "gemini" | "deepseek" | "zhipu") => 0xa0b6ff,
            (false, "gemini" | "deepseek" | "zhipu") => 0x3658b6,
            (true, "qwen") => 0xc4b0ed,
            (false, "qwen") => 0x6b469a,
            (true, "kimi" | "pi") => 0x89d4c0,
            (false, "kimi" | "pi") => 0x226b5a,
            (true, _) => 0xe3e9f0,
            (false, _) => 0x293641,
        })
        .into()
    }
}

pub(super) fn text(value: impl Into<SharedString>, size: f32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size * 1.5))
        .child(value.into())
}
pub(super) fn hint(key: L10nKey, c: Colors) -> Div {
    text(t(key), 11.)
        .line_height(px(18.7))
        .min_h(px(18.7))
        .mt(px(7.))
        .text_color(c.muted)
}
pub(super) fn action(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    c: Colors,
    disabled: bool,
) -> Stateful<Div> {
    let label = label.into();
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .px(px(13.))
        .py(px(7.))
        .border_1()
        .border_color(if primary { c.on } else { c.line })
        .rounded(px(6.))
        .bg(if primary { c.on } else { c.raised })
        .text_color(if primary { c.on_fg } else { c.fg })
        .text_size(px(12.))
        .line_height(px(18.))
        .when(primary, |el| el.font_weight(FontWeight::SEMIBOLD))
        .cursor_pointer()
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .when(!disabled, |el| {
            el.focusable()
                .focus_visible(move |style| style.border_color(c.accent))
        })
        .child(label)
}
pub(super) fn brand(provider: &Provider, size: f32, c: Colors) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(size))
        .flex_shrink_0()
        .border_1()
        .border_color(c.edge)
        .rounded(px(if size == 34. { 9. } else { 8. }))
        .bg(c.tile)
        .text_color(c.icon(&provider.icon))
        .font_family("Consolas")
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(12.))
        .when(provider.icon.is_empty(), |el| {
            el.child(provider.mark.clone())
        })
        .when(!provider.icon.is_empty(), |el| {
            el.child(
                Icon::empty()
                    .path(SharedString::from(format!(
                        "icons/agents/{}.svg",
                        provider.icon
                    )))
                    .size(px(22.))
                    .text_color(c.symbol(&provider.icon)),
            )
        })
}
pub(super) fn focus_ring<E: Styled>(element: E, focused: bool, c: Colors) -> E {
    if focused {
        element.shadow(vec![
            gpui::BoxShadow {
                color: c.accent,
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(4.),
                inset: false,
            },
            gpui::BoxShadow {
                color: c.bg,
                offset: gpui::point(px(0.), px(0.)),
                blur_radius: px(0.),
                spread_radius: px(2.),
                inset: false,
            },
        ])
    } else {
        element
    }
}

pub(super) fn input(entity: &Entity<InputState>, mono: bool, disabled: bool, c: Colors) -> Input {
    Input::new(entity)
        .appearance(false)
        .bordered(false)
        .focus_bordered(false)
        .disabled(disabled)
        .tab_index(if disabled { -1 } else { 0 })
        .flex_1()
        .min_w_0()
        .h(px(37.5))
        .px(px(11.))
        .py(px(9.))
        .text_size(px(13.))
        .line_height(px(19.5))
        .font_family(if mono { "Consolas" } else { "Segoe UI" })
        .text_color(c.fg)
        .map(|input| gpui::Styled::h(input, px(37.5)))
}
pub(super) fn field(
    label: impl Into<SharedString>,
    control: AnyElement,
    small: bool,
    compact: bool,
    c: Colors,
) -> Div {
    div()
        .flex()
        .when(small, |el| el.flex_col())
        .gap(px(if small {
            6.
        } else if compact {
            10.
        } else {
            16.
        }))
        .mb(px(if small { 18. } else { 22. }))
        .child(
            text(label, 12.)
                .text_color(c.muted)
                .flex_shrink_0()
                .when(!small, |el| {
                    el.w(px(if compact { 58. } else { 86. }))
                        .text_right()
                        .pt(px(9.))
                }),
        )
        .child(div().flex_1().min_w_0().child(control))
}

pub(super) fn blend(from: Hsla, to: Hsla, delta: f32) -> Hsla {
    let from: gpui::Rgba = from.into();
    let to: gpui::Rgba = to.into();
    gpui::Rgba {
        r: from.r + (to.r - from.r) * delta,
        g: from.g + (to.g - from.g) * delta,
        b: from.b + (to.b - from.b) * delta,
        a: from.a + (to.a - from.a) * delta,
    }
    .into()
}

impl Tty7App {
    pub(super) fn provider_hover(
        &self,
        element: Stateful<Div>,
        id: impl Into<String>,
        from: [Hsla; 3],
        to: [Hsla; 3],
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let id = id.into();
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let mut motions = state.hover_motion.borrow_mut();
        let motion = motions
            .entry(id.clone())
            .or_insert_with(|| super::motion::Toggle::settled(false));
        let delta = motion.sample(Instant::now());
        element
            .bg(blend(from[0], to[0], delta))
            .text_color(blend(from[1], to[1], delta))
            .border_color(blend(from[2], to[2], delta))
            .on_hover(cx.listener(move |this, hovered, window, cx| {
                if let Some(state) = this.active_settings().and_then(|s| s.providers.as_ref()) {
                    if let Some(motion) = state.hover_motion.borrow_mut().get_mut(&id) {
                        motion.retarget(
                            *hovered,
                            !crate::ui::tab_strip::badge_motion_enabled(),
                            Instant::now(),
                        );
                    }
                }
                this.animate_settings_providers(window, cx);
                cx.notify();
            }))
    }

    pub(crate) fn render_settings_providers(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = Colors::new(cx.theme().is_dark());
        let width = window.viewport_size().width.as_f32();
        let small = width <= 767.;
        let compact = width <= 1050.;
        let nav_width = if small {
            136.
        } else if compact {
            176.
        } else {
            220.
        };
        let list_width = if compact { 210. } else { 280. };
        let Some(state) = self.active_settings().and_then(|s| s.providers.as_ref()) else {
            return div();
        };
        if state.detail_motion.running(Instant::now())
            || state.icon_motion.running(Instant::now())
            || state.model_motion.running(Instant::now())
            || state
                .hover_motion
                .borrow()
                .values()
                .any(|motion| motion.running(Instant::now()))
            || state
                .switch_motion
                .borrow()
                .values()
                .any(|motion| motion.running(Instant::now()))
        {
            window.request_animation_frame();
        }
        let nav_items = [
            (SettingsSection::General, "⚙\u{fe0e}", None),
            (SettingsSection::Appearance, "◐", None),
            (SettingsSection::Terminal, "›_", None),
            (SettingsSection::KeyboardMouse, "Aa", None),
            (
                SettingsSection::WindowTabs,
                "",
                Some("icons/panel-left.svg"),
            ),
            (SettingsSection::Ssh, "◎", None),
            (SettingsSection::Agents, "", Some("icons/agents/pi.svg")),
            (SettingsSection::Providers, "", Some("icons/package.svg")),
            (SettingsSection::About, "", Some("icons/circle-info.svg")),
        ];
        let navigation = div()
            .w(px(nav_width))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(c.nav)
            .border_r_1()
            .border_color(c.line)
            .px(px(if small {
                7.
            } else if compact {
                8.
            } else {
                12.
            }))
            .py(px(if small {
                20.
            } else if compact {
                24.
            } else {
                26.
            }))
            .child(
                text(t(L10nKey::SettingsHeader), if small { 18. } else { 21. })
                    .font_weight(FontWeight::SEMIBOLD)
                    .mx(px(if small { 8. } else { 12. }))
                    .mb(px(if small { 20. } else { 24. })),
            )
            .child(
                div()
                    .id("providers-nav-scroll")
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex_1()
                    .child(div().flex().flex_col().gap(px(4.)).children(
                        nav_items.into_iter().map(|(section, glyph, icon)| {
                            let active = section == SettingsSection::Providers;
                            div()
                                .id(("providers-nav", section as usize))
                                .flex()
                                .items_center()
                                .gap(px(if small { 8. } else { 12. }))
                                .px(px(if small { 8. } else { 13. }))
                                .py(px(if small { 9. } else { 10. }))
                                .rounded(px(6.))
                                .text_size(px(if small { 12. } else { 14. }))
                                .line_height(px(if small { 18. } else { 21. }))
                                .text_color(if active { c.fg } else { c.muted })
                                .when(active, |el| el.bg(c.selected))
                                .map(|el| {
                                    self.provider_hover(
                                        el,
                                        format!("nav-{}", section as usize),
                                        [
                                            if active {
                                                c.selected
                                            } else {
                                                gpui::transparent_black()
                                            },
                                            if active { c.fg } else { c.muted },
                                            gpui::transparent_black(),
                                        ],
                                        [c.hover, c.fg, gpui::transparent_black()],
                                        cx,
                                    )
                                })
                                .role(gpui::Role::Button)
                                .aria_label(t(section.title()))
                                .aria_selected(active)
                                .cursor_pointer()
                                .focusable()
                                .child(
                                    div()
                                        .w(px(if icon.is_some() {
                                            17.
                                        } else if small {
                                            14.
                                        } else {
                                            18.
                                        }))
                                        .text_size(px(15.))
                                        .line_height(px(22.5))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_center()
                                        .when_some(icon, |el, path| {
                                            el.child(
                                                Icon::empty()
                                                    .path(path)
                                                    .size(px(17.))
                                                    .text_color(c.utility_icon())
                                                    .opacity(0.8),
                                            )
                                        })
                                        .when(icon.is_none(), |el| el.child(glyph)),
                                )
                                .child(
                                    text(
                                        t(if section == SettingsSection::Agents {
                                            L10nKey::ProvidersAgents
                                        } else {
                                            section.title()
                                        }),
                                        if small { 12. } else { 14. },
                                    )
                                    .min_w_0(),
                                )
                                .when(active && !small, |el| {
                                    el.child(
                                        text(t(L10nKey::ProvidersBadge), 10.)
                                            .ml_auto()
                                            .px(px(4.))
                                            .py(px(1.))
                                            .border_1()
                                            .border_color(c.line)
                                            .rounded(px(4.))
                                            .text_color(c.accent),
                                    )
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.navigate_settings(section, None, window, cx)
                                }))
                        }),
                    )),
            )
            .child(
                text(t(L10nKey::ProvidersDemoNote), 11.)
                    .text_color(c.muted)
                    .pt(px(20.))
                    .px(px(if small { 8. } else { 12. })),
            );
        let query = state.search.read(cx).value().trim().to_lowercase();
        let records: Vec<_> = state
            .store
            .records
            .iter()
            .filter(|p| {
                format!("{} {}", p.name, p.domain().unwrap_or_default())
                    .to_lowercase()
                    .contains(&query)
            })
            .collect();
        let list = div()
            .flex()
            .flex_col()
            .w_full()
            .min_h_0()
            .flex_1()
            .when(small, |el| {
                el.flex_none().h(px(300.)).border_b_1().border_color(c.line)
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .px(px(16.))
                    .py(px(12.))
                    .h(px(81.))
                    .flex_shrink_0()
                    .child(
                        div()
                            .w_full()
                            .max_w(px(if small {
                                width - nav_width - 34.
                            } else {
                                list_width - 32.
                            }))
                            .h(px(34.))
                            .border_1()
                            .border_color(c.line)
                            .rounded(px(6.))
                            .bg(c.raised)
                            .child(
                                Input::new(&state.search)
                                    .appearance(false)
                                    .map(|input| gpui::Styled::h(input, px(32.)))
                                    .px(px(11.))
                                    .py(px(7.))
                                    .text_size(px(12.))
                                    .line_height(px(18.))
                                    .text_color(c.fg),
                            ),
                    )
                    .child(
                        text(
                            t_fmt(
                                L10nKey::ProvidersCount,
                                &[("count", &records.len().to_string())],
                            ),
                            11.,
                        )
                        .text_color(c.muted),
                    ),
            )
            .child(
                div()
                    .id("providers-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&state.list_scroll)
                    .px(px(8.))
                    .pb(px(16.))
                    .pr(px(16.))
                    .when(records.is_empty(), |el| {
                        el.child(
                            text(t(L10nKey::ProvidersNoMatches), 13.)
                                .p(px(12.))
                                .py(px(40.))
                                .text_color(c.muted),
                        )
                    })
                    .children(
                        records
                            .into_iter()
                            .map(|p| self.provider_row(p, small, c, cx)),
                    ),
            )
            .when(!small, |el| {
                el.child(
                    text(t(L10nKey::ProvidersListNote), 11.)
                        .line_height(px(17.6))
                        .text_color(c.muted)
                        .w(px(list_width))
                        .h(px(62.))
                        .flex_shrink_0()
                        .px(px(16.))
                        .py(px(12.))
                        .overflow_hidden(),
                )
            });
        let settings_focus = self.active_settings().unwrap().focus_handle.clone();
        let body = div()
            .id("provider-body-scroll")
            .relative()
            .flex()
            .when(small, |el| el.flex_col())
            .flex_1()
            .min_h_0()
            .when(small, |el| el.overflow_y_scroll())
            .when(!small, |el| el.overflow_hidden())
            .child(list)
            .when(state.store.editor.is_some(), |el| {
                el.child(self.provider_detail(small, compact, list_width, c, window, cx))
            });
        div()
            .track_focus(&settings_focus)
            .key_context("Settings")
            .size_full()
            .flex()
            .flex_col()
            .font_family("Segoe UI")
            .text_size(px(14.))
            .line_height(px(21.))
            .text_color(c.fg)
            .bg(c.bg)
            .border_1()
            .border_color(c.line)
            .rounded(px(12.))
            .overflow_hidden()
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if !this.escape_settings_providers(window, cx) {
                        this.close_settings_checked(window, cx);
                    }
                    cx.stop_propagation();
                } else if matches!(event.keystroke.key.as_str(), "up" | "down" | "home" | "end") {
                    let model_focused = this
                        .active_settings()
                        .and_then(|s| s.providers.as_ref())
                        .is_some_and(|state| state.model.focus_handle(cx).is_focused(window));
                    if model_focused {
                        this.move_settings_provider_model(&event.keystroke.key, window, cx);
                        cx.stop_propagation();
                    }
                }
            }))
            .child(self.provider_titlebar(c, cx))
            .child(
                div().flex().flex_1().min_h_0().child(navigation).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(16.))
                                .px(px(if small {
                                    14.
                                } else if compact {
                                    22.
                                } else {
                                    24.
                                }))
                                .py(px(if compact && !small { 22. } else { 20. }))
                                .flex_shrink_0()
                                .child(
                                    text(t(SettingsSection::Providers.title()), 12.)
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .child(
                                    action(
                                        "providers-add",
                                        t(L10nKey::ProvidersAdd),
                                        true,
                                        c,
                                        false,
                                    )
                                    .map(|el| {
                                        self.provider_hover(
                                            el,
                                            "providers-add",
                                            [c.on, c.on_fg, c.on],
                                            [c.on, c.on_fg, c.on],
                                            cx,
                                        )
                                    })
                                    .on_click(cx.listener(
                                        |this, _, window, cx| {
                                            let Some(state) = this
                                                .active_settings_mut()
                                                .and_then(|s| s.providers.as_mut())
                                            else {
                                                return;
                                            };
                                            let id = state.store.add(t(L10nKey::ProvidersNew));
                                            state.search.update(cx, |input, cx| {
                                                input.set_value("", window, cx)
                                            });
                                            this.open_settings_provider(&id, window, cx);
                                            if let Some(state) = this
                                                .active_settings_mut()
                                                .and_then(|s| s.providers.as_mut())
                                            {
                                                state.feedback = Some(L10nKey::ProvidersNewHint);
                                            }
                                        },
                                    )),
                                ),
                        )
                        .child(body),
                ),
            )
    }

    fn provider_titlebar(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        div()
            .h(px(42.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_between()
            .px(px(17.))
            .border_b_1()
            .border_color(c.line)
            .text_color(c.muted)
            .on_mouse_down(MouseButton::Left, |event, window, _| {
                if event.click_count == 2 {
                    window.zoom_window();
                } else {
                    window.start_window_move();
                }
            })
            .child(text(format!("tty7 · {}", t(L10nKey::SettingsHeader)), 12.))
            .child(
                div().flex().gap(px(12.)).children(
                    [
                        ("provider-minimize", "−"),
                        ("provider-maximize", "□"),
                        ("provider-close", "×"),
                    ]
                    .into_iter()
                    .map(|(id, label)| {
                        div()
                            .id(id)
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .role(gpui::Role::Button)
                            .aria_label(id)
                            .focusable()
                            .focus_visible(move |style| style.bg(c.hover))
                            .map(|el| {
                                self.provider_hover(
                                    el,
                                    id,
                                    [
                                        gpui::transparent_black(),
                                        c.muted,
                                        gpui::transparent_black(),
                                    ],
                                    [c.hover, c.muted, gpui::transparent_black()],
                                    cx,
                                )
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, window, cx| match id {
                                "provider-minimize" => window.minimize_window(),
                                "provider-maximize" => window.zoom_window(),
                                _ => this.close_settings_checked(window, cx),
                            }))
                            .child(text(label, 14.))
                    }),
                ),
            )
    }

    fn provider_row(
        &self,
        p: &Provider,
        small: bool,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let selected = state.store.selection.as_deref() == Some(&p.id);
        let id = p.id.clone();
        let toggle_id = id.clone();
        let now = Instant::now();
        let mut switches = state.switch_motion.borrow_mut();
        let motion = switches
            .entry(id.clone())
            .or_insert_with(|| super::motion::Toggle::settled(p.enabled));
        motion.retarget(
            p.enabled,
            !crate::ui::tab_strip::badge_motion_enabled(),
            now,
        );
        let toggle_progress = motion.sample(now);
        drop(switches);
        div()
            .id(SharedString::from(format!("provider-row-{id}")))
            .flex()
            .items_center()
            .gap(px(if small { 7. } else { 12. }))
            .min_h(px(80.))
            .px(px(9.))
            .py(px(8.))
            .border_b_1()
            .border_color(if selected { c.selected } else { c.line })
            .rounded(px(5.))
            .when(selected, |el| el.bg(c.selected))
            .map(|el| {
                self.provider_hover(
                    el,
                    format!("row-{id}"),
                    [
                        if selected {
                            c.selected
                        } else {
                            gpui::transparent_black()
                        },
                        c.fg,
                        if selected { c.selected } else { c.line },
                    ],
                    [
                        if selected { c.selected } else { c.raised },
                        c.fg,
                        if selected { c.selected } else { c.line },
                    ],
                    cx,
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("provider-open-{id}")))
                    .flex()
                    .items_center()
                    .gap(px(if small { 8. } else { 13. }))
                    .flex_1()
                    .min_w_0()
                    .py(px(6.))
                    .cursor_pointer()
                    .focusable()
                    .role(gpui::Role::Button)
                    .aria_label(p.name.clone())
                    .aria_selected(selected)
                    .focus_visible(move |style| style.bg(c.raised))
                    .child(brand(p, if small { 28. } else { 34. }, c))
                    .child(
                        div()
                            .min_w_0()
                            .child(
                                text(p.name.clone(), if small { 12. } else { 14. })
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_ellipsis(),
                            )
                            .child(
                                text(
                                    format!(
                                        "{} · {}",
                                        p.domain()
                                            .unwrap_or_else(
                                                || t(L10nKey::ProvidersMissingUrl).into()
                                            ),
                                        t_fmt(
                                            L10nKey::ProvidersModelCount,
                                            &[("count", &p.models.len().to_string())]
                                        )
                                    ),
                                    if small { 10. } else { 12. },
                                )
                                .mt(px(3.))
                                .text_color(c.muted)
                                .text_ellipsis(),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_settings_provider(&id, window, cx)
                    })),
            )
            .when(!small, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_w(px(130.))
                        .font_family("Consolas")
                        .text_color(c.muted)
                        .child(div().size(px(6.)).rounded_full().bg(if p.key.is_empty() {
                            c.muted
                        } else {
                            c.ok
                        }))
                        .child(text(
                            p.mask()
                                .unwrap_or_else(|| t(L10nKey::ProvidersMissingKey).into()),
                            12.,
                        )),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("provider-toggle-{toggle_id}")))
                    .flex()
                    .items_center()
                    .w(px(if small { 30. } else { 34. }))
                    .h(px(if small { 18. } else { 20. }))
                    .px(px(2.))
                    .border_1()
                    .border_color(blend(c.line, c.on, toggle_progress))
                    .rounded_full()
                    .bg(blend(c.hover, c.on, toggle_progress))
                    .role(gpui::Role::Switch)
                    .aria_label(p.name.clone())
                    .aria_toggled(if p.enabled {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .when(state.store.editor.is_none(), |el| {
                        el.cursor_pointer().focusable()
                    })
                    .child(
                        div()
                            .size(px(if small { 12. } else { 14. }))
                            .relative()
                            .left(px(toggle_progress * if small { 12. } else { 14. }))
                            .rounded_full()
                            .bg(blend(c.muted, c.on_fg, toggle_progress)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(state) = this
                            .active_settings_mut()
                            .and_then(|s| s.providers.as_mut())
                        {
                            state.store.toggle(&toggle_id);
                            if let Some(provider) =
                                state.store.records.iter().find(|p| p.id == toggle_id)
                            {
                                if let Some(motion) =
                                    state.switch_motion.borrow_mut().get_mut(&toggle_id)
                                {
                                    motion.retarget(
                                        provider.enabled,
                                        !crate::ui::tab_strip::badge_motion_enabled(),
                                        Instant::now(),
                                    );
                                }
                            }
                        }
                        this.animate_settings_providers(window, cx);
                        cx.notify();
                    })),
            )
            .when(!small, |el| {
                el.child(text("›", 20.).ml_auto().text_color(c.muted))
            })
    }
}
