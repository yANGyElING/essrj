use super::model::Provider;
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::settings::SettingsSection;
use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable as _, FontWeight, Hsla, SharedString,
    Stateful, Window, div, prelude::*, px, rgb,
};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme as _, Icon};
use std::time::Instant;

#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub bg: Hsla,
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
    fn new(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            bg: theme.background,
            raised: theme.secondary,
            hover: theme.secondary_hover,
            selected: theme.list_active,
            line: theme.border,
            fg: theme.foreground,
            muted: theme.muted_foreground,
            accent: theme.primary,
            on: theme.primary,
            on_fg: theme.primary_foreground,
            ok: theme.success,
            danger: theme.danger,
            segment: theme.secondary_active,
            segment_fg: theme.secondary_foreground,
            tile: theme.secondary,
            edge: theme.input,
            icon_hover: theme.secondary_hover,
            dark: theme.is_dark(),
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
        self.muted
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
        .when(mono, |input| input.font_family("Consolas"))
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
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let c = Colors::new(cx);
        let small = width <= 600.;
        let compact = width <= 850.;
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
                            .when(!small, |el| el.max_w(px(list_width - 32.)))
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
                    .debug_selector(|| "providers-list".into())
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
                el.child(self.provider_detail(small, compact, list_width, width, c, window, cx))
            });
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let model_focused = this
                    .active_settings()
                    .and_then(|s| s.providers.as_ref())
                    .is_some_and(|state| state.model.focus_handle(cx).is_focused(window));
                if model_focused && matches!(key, "up" | "down" | "home" | "end") {
                    this.move_settings_provider_model(key, window, cx);
                    cx.stop_propagation();
                }
            }))
            .when(
                state.store.editor.is_none() && state.message.is_some(),
                |el| {
                    el.child(
                        text(state.message.clone().unwrap_or_default(), 12.)
                            .text_color(c.accent)
                            .px(px(16.))
                            .py(px(8.)),
                    )
                },
            )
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
                    .py(px(20.))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t(SettingsSection::Providers.title())),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .when(
                                state.store.editor.is_none() && self.provider_sync_blocked(),
                                |el| {
                                    el.child(
                                        action(
                                            "providers-retry-sync",
                                            t(L10nKey::ProvidersRetrySync),
                                            false,
                                            c,
                                            false,
                                        )
                                        .debug_selector(|| "providers-retry-sync".into())
                                        .on_click(
                                            cx.listener(|this, _, _, cx| {
                                                this.retry_settings_provider_sync(cx);
                                            }),
                                        ),
                                    )
                                },
                            )
                            .child(
                                action("providers-add", t(L10nKey::ProvidersAdd), true, c, false)
                                    .debug_selector(|| "providers-add".into())
                                    .map(|el| {
                                        self.provider_hover(
                                            el,
                                            "providers-add",
                                            [c.on, c.on_fg, c.on],
                                            [c.on, c.on_fg, c.on],
                                            cx,
                                        )
                                    })
                                    .on_click(cx.listener(|this, _, window, cx| {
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
                                    })),
                            ),
                    ),
            )
            .child(body)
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
                    .cursor_pointer()
                    .focusable()
                    .child(
                        div()
                            .size(px(if small { 12. } else { 14. }))
                            .relative()
                            .left(px(toggle_progress * if small { 12. } else { 14. }))
                            .rounded_full()
                            .bg(blend(c.muted, c.on_fg, toggle_progress)),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change_settings_provider(toggle_id.clone(), false, window, cx);
                        this.animate_settings_providers(window, cx);
                        cx.notify();
                    })),
            )
            .when(!small, |el| {
                el.child(text("›", 20.).ml_auto().text_color(c.muted))
            })
    }
}
