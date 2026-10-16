use self::ui_px as px;
use super::model::Provider;
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::settings::SettingsSection;
use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable as _, FontWeight, Hsla, SharedString,
    Stateful, Window, div, prelude::*, rgb,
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
    pub input: Hsla,
    pub input_edge: Hsla,
    pub button: Hsla,
    pub button_edge: Hsla,
    pub primary_hover: Hsla,
    pub segment_bg: Hsla,
    pub checked: Hsla,
    pub switch_off: Hsla,
    pub switch_thumb: Hsla,
    pub dark: bool,
}
impl Colors {
    fn new(cx: &App) -> Self {
        let theme = cx.theme();
        if !theme.is_dark() {
            return Self {
                bg: rgb(0xffffff).into(),
                raised: rgb(0xf5f5f5).into(),
                hover: rgb(0xebebeb).into(),
                selected: rgb(0xedf3ff).into(),
                line: rgb(0xe4e4e4).into(),
                fg: rgb(0x242424).into(),
                muted: rgb(0x666666).into(),
                accent: rgb(0x2167e8).into(),
                on: rgb(0x2167e8).into(),
                on_fg: rgb(0xffffff).into(),
                ok: theme.success,
                danger: rgb(0xb42318).into(),
                segment: rgb(0xffffff).into(),
                segment_fg: rgb(0x242424).into(),
                tile: rgb(0xffffff).into(),
                edge: rgb(0xdddddd).into(),
                icon_hover: rgb(0xebebeb).into(),
                input: rgb(0xf1f1f1).into(),
                input_edge: rgb(0xdedede).into(),
                button: rgb(0xffffff).into(),
                button_edge: rgb(0xd6d6d6).into(),
                primary_hover: rgb(0x1558cf).into(),
                segment_bg: rgb(0xededed).into(),
                checked: rgb(0x164ea8).into(),
                switch_off: rgb(0xb8b8b8).into(),
                switch_thumb: rgb(0xffffff).into(),
                dark: false,
            };
        }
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
            input: theme.background,
            input_edge: theme.input,
            button: theme.secondary,
            button_edge: theme.input,
            primary_hover: theme.primary_hover,
            segment_bg: theme.secondary,
            checked: theme.foreground,
            switch_off: theme.muted_foreground,
            switch_thumb: theme.primary_foreground,
            dark: true,
        }
    }
    pub(super) fn symbol(self, icon: &str) -> Hsla {
        if self.dark {
            return self.fg;
        }
        rgb(match icon {
            "claude" => 0xa0441a,
            "gemini" | "deepseek" | "zhipu" => 0x3558c3,
            "qwen" => 0x7640a5,
            "kimi" | "pi" => 0x15614c,
            _ => 0x333333,
        })
        .into()
    }
    pub(super) fn utility_icon(self) -> Hsla {
        self.muted
    }
    pub(super) fn icon(self, icon: &str) -> Hsla {
        if self.dark {
            return self.fg;
        }
        rgb(match icon {
            "claude" => 0x9c4a2d,
            "gemini" | "deepseek" | "zhipu" => 0x3658b6,
            "qwen" => 0x6b469a,
            "kimi" | "pi" => 0x226b5a,
            _ => 0x293641,
        })
        .into()
    }
}

/// Demo pixels at the default 16px interface size, scaled with the settings host.
pub(super) fn ui_px(value: f32) -> gpui::Rems {
    gpui::rems(value / crate::core::config::UI_FONT_SIZE_DEFAULT)
}

pub(super) fn hit_size(cx: &App) -> gpui::Pixels {
    let scale = cx.global::<crate::core::config::Config>().ui_font_size
        / crate::core::config::UI_FONT_SIZE_DEFAULT;
    gpui::px((24. * scale).max(24.))
}

pub(super) fn hit_margin(occupied: f32, cx: &App) -> gpui::Pixels {
    let scale = cx.global::<crate::core::config::Config>().ui_font_size
        / crate::core::config::UI_FONT_SIZE_DEFAULT;
    gpui::px((occupied * scale - f32::from(hit_size(cx))) / 2.)
}

pub(super) fn text(value: impl Into<SharedString>, size: f32) -> Div {
    div()
        .text_size(px(size))
        .line_height(px(size * 1.5))
        .child(value.into())
}
pub(super) fn hint(key: L10nKey, c: Colors) -> Div {
    text(t(key), 11.)
        .line_height(px(16.5))
        .min_h(px(16.5))
        .mt(px(5.))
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
        .gap(px(6.))
        .min_h(px(30.))
        .px(px(10.))
        .py(px(6.))
        .border_1()
        .border_color(if primary { c.on } else { c.button_edge })
        .rounded(px(6.))
        .bg(if primary { c.on } else { c.button })
        .text_color(if primary { c.on_fg } else { c.fg })
        .text_size(px(12.))
        .line_height(px(16.))
        .when(!disabled, |el| el.cursor_pointer())
        .when(disabled, |el| el.opacity(0.5))
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .when(!disabled, |el| {
            el.focusable()
                .focus_visible(move |style| focus_ring(style, true, c))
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
        .rounded(px(6.))
        .bg(c.tile)
        .text_color(c.icon(&provider.icon))
        .font_family("Consolas")
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(11.))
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
                    .size(px(if size <= 28. { 20. } else { 22. }))
                    .text_color(c.symbol(&provider.icon)),
            )
        })
}
pub(super) fn focus_ring<E: Styled>(element: E, focused: bool, c: Colors) -> E {
    if focused {
        element.shadow(vec![
            gpui::BoxShadow {
                color: c.accent,
                offset: gpui::point(gpui::px(0.), gpui::px(0.)),
                blur_radius: gpui::px(0.),
                spread_radius: gpui::px(3.),
                inset: false,
            },
            gpui::BoxShadow {
                color: c.bg,
                offset: gpui::point(gpui::px(0.), gpui::px(0.)),
                blur_radius: gpui::px(0.),
                spread_radius: gpui::px(1.),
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
        .h(px(30.))
        .px(px(8.))
        .py(px(6.))
        .text_size(px(if mono { 11. } else { 12. }))
        .line_height(px(18.))
        .when(mono, |input| input.font_family("Consolas"))
        .text_color(c.fg)
        .map(|input| gpui::Styled::h(input, px(30.)))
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
            5.
        } else if compact {
            10.
        } else {
            12.
        }))
        .mb(px(if small { 14. } else { 12. }))
        .child(
            text(label, 12.)
                .text_color(c.muted)
                .flex_shrink_0()
                .when(!small, |el| {
                    el.w(px(if compact { 76. } else { 88. }))
                        .text_right()
                        .pt(px(7.))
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
        let scale = f32::from(window.rem_size()) / crate::core::config::UI_FONT_SIZE_DEFAULT;
        let width = width / scale;
        // Native settings keeps its navigation at narrow widths; compare content budgets,
        // excluding the Demo's outer padding, window border and compact 140px navigation.
        let small = width <= 605.;
        let compact = width <= 880.;
        let list_width = if compact { 198. } else { 232. };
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
            .min_w_0()
            .min_h_0()
            .when(!small, |el| {
                el.w(px(list_width))
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(c.line)
            })
            .when(small, |el| {
                el.w_full().flex_none().border_b_1().border_color(c.line)
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(7.))
                    .px(px(if small { 14. } else { 12. }))
                    .pt(px(if small { 10. } else { 12. }))
                    .pb(px(8.))
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .w_full()
                            .h(px(32.))
                            .px(px(8.))
                            .border_1()
                            .border_color(c.line)
                            .rounded(px(6.))
                            .bg(c.raised)
                            .map(|el| {
                                focus_ring(el, state.search.focus_handle(cx).is_focused(window), c)
                            })
                            .child(
                                Icon::empty()
                                    .path("icons/search.svg")
                                    .size(px(15.))
                                    .text_color(c.utility_icon()),
                            )
                            .child(
                                Input::new(&state.search)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .flex_1()
                                    .min_w_0()
                                    .map(|input| gpui::Styled::h(input, px(30.)))
                                    .px_0()
                                    .py(px(6.))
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
                        .px(px(2.))
                        .text_color(c.muted),
                    ),
            )
            .child(
                div()
                    .id("providers-list")
                    .debug_selector(|| "providers-list".into())
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_h_0()
                    .when(!small, |el| el.flex_1())
                    .when(small, |el| el.flex_none().max_h(px(168.)))
                    .overflow_y_scroll()
                    .track_scroll(&state.list_scroll)
                    .px(px(if small { 10. } else { 8. }))
                    .mb(px(if small { 10. } else { 0. }))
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
                        .line_height(px(16.))
                        .text_color(c.muted)
                        .flex_shrink_0()
                        .mt_auto()
                        .px(px(14.))
                        .pt(px(18.))
                        .pb(px(14.)),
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
            .bg(c.bg)
            .text_color(c.fg)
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
                    .gap(px(14.))
                    .px(px(if small { 14. } else { 22. }))
                    .h(px(if small { 55. } else { 64. }))
                    .border_b_1()
                    .border_color(c.line)
                    .flex_shrink_0()
                    .child(
                        text(t(SettingsSection::Providers.title()), 17.)
                            .font_weight(FontWeight::SEMIBOLD),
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
                                action("providers-add", t(L10nKey::ProvidersAdd), false, c, false)
                                    .flex_row_reverse()
                                    .debug_selector(|| "providers-add".into())
                                    .map(|el| {
                                        self.provider_hover(
                                            el,
                                            "providers-add",
                                            [c.button, c.fg, c.button_edge],
                                            [c.raised, c.fg, c.button_edge],
                                            cx,
                                        )
                                    })
                                    .child(
                                        Icon::empty()
                                            .path("icons/plus.svg")
                                            .size(px(15.))
                                            .text_color(c.utility_icon()),
                                    )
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
            .gap(px(8.))
            .min_h(px(if small { 48. } else { 52. }))
            .flex_shrink_0()
            .px(px(6.))
            .py(px(3.))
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
                        gpui::transparent_black(),
                    ],
                    [
                        if selected { c.selected } else { c.raised },
                        c.fg,
                        gpui::transparent_black(),
                    ],
                    cx,
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("provider-open-{id}")))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .flex_1()
                    .min_w_0()
                    .py(px(5.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .focusable()
                    .role(gpui::Role::Button)
                    .aria_label(p.name.clone())
                    .aria_selected(selected)
                    .focus_visible(move |style| focus_ring(style, true, c))
                    .child(brand(p, 28., c))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                text(p.name.clone(), 12.)
                                    .line_height(px(16.))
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
                                    10.,
                                )
                                .line_height(px(14.))
                                .mt(px(2.))
                                .text_color(c.muted)
                                .text_ellipsis(),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_settings_provider(&id, window, cx)
                    })),
            )
            .child(
                div()
                    .id(SharedString::from(format!("provider-toggle-{toggle_id}")))
                    .flex()
                    .items_center()
                    .w(px(27.))
                    .h(hit_size(cx))
                    .min_w(gpui::px(24.))
                    .flex_shrink_0()
                    .rounded(px(4.))
                    .role(gpui::Role::Switch)
                    .aria_label(p.name.clone())
                    .aria_toggled(if p.enabled {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .cursor_pointer()
                    .focusable()
                    .focus_visible(move |style| focus_ring(style, true, c))
                    .child(
                        div()
                            .w(px(27.))
                            .h(px(16.))
                            .p(px(2.))
                            .rounded_full()
                            .bg(blend(c.switch_off, c.on, toggle_progress))
                            .child(
                                div()
                                    .size(px(12.))
                                    .relative()
                                    .left(px(toggle_progress * 11.))
                                    .rounded_full()
                                    .bg(c.switch_thumb),
                            ),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.change_settings_provider(toggle_id.clone(), false, window, cx);
                        this.animate_settings_providers(window, cx);
                        cx.notify();
                    })),
            )
    }
}
