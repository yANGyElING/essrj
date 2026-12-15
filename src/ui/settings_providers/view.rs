use self::ui_px as px;
use super::model::Provider;
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::settings_style;
use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable as _, FontWeight, Hsla, SharedString,
    Stateful, Window, div, prelude::*, rgb,
};
use gpui_component::input::{Input, InputState};
use gpui_component::{ActiveTheme as _, Icon, h_flex, v_flex};
use std::time::Instant;

/// The three request formats a provider can speak, in the order the segment
/// control and the detail header both show them.
pub(super) const API_LABELS: [&str; 3] = ["Chat Completions", "Responses", "Anthropic Messages"];

#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub rail: Hsla,
    pub bg: Hsla,
    pub raised: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub line: Hsla,
    pub fg: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub on: Hsla,
    pub on_fg: Hsla,
    pub ok: Hsla,
    pub ok_soft: Hsla,
    pub warn: Hsla,
    pub warn_soft: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub segment: Hsla,
    pub segment_fg: Hsla,
    pub edge: Hsla,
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
    pub(super) fn new(cx: &App) -> Self {
        let theme = cx.theme();
        let chrome = settings_style::chrome(cx);
        let dark = theme.is_dark();
        let accent = theme.primary;
        let ok: Hsla = if dark {
            rgb(0x3fc686).into()
        } else {
            rgb(0x1b8f56).into()
        };
        let warn: Hsla = if dark {
            rgb(0xe5a03c).into()
        } else {
            rgb(0xb97312).into()
        };
        let danger: Hsla = if dark {
            rgb(0xeb5e55).into()
        } else {
            rgb(0xc93b34).into()
        };
        let page: Hsla = chrome.page.into();
        let rail = if dark {
            blend(page, gpui::black(), 0.16)
        } else {
            blend(page, gpui::black(), 0.025)
        };
        Self {
            rail,
            bg: chrome.card.into(),
            raised: chrome.well.into(),
            hover: chrome.hover.into(),
            selected: chrome.nav_active.into(),
            line: chrome.hair,
            fg: theme.foreground,
            muted: chrome.desc.into(),
            accent,
            accent_soft: accent.opacity(if dark { 0.15 } else { 0.10 }),
            on: theme.primary,
            on_fg: theme.primary_foreground,
            ok,
            ok_soft: ok.opacity(if dark { 0.14 } else { 0.11 }),
            warn,
            warn_soft: warn.opacity(if dark { 0.15 } else { 0.12 }),
            danger,
            danger_soft: danger.opacity(if dark { 0.14 } else { 0.10 }),
            segment: chrome.seg_on.into(),
            segment_fg: theme.foreground,
            edge: chrome.card_edge.into(),
            input: chrome.control.into(),
            input_edge: chrome.control_edge.into(),
            button: chrome.control.into(),
            button_edge: chrome.control_edge.into(),
            primary_hover: theme.primary_hover,
            segment_bg: chrome.well.into(),
            checked: theme.foreground,
            switch_off: chrome.track.into(),
            switch_thumb: theme.primary_foreground,
            dark,
        }
    }

    pub(super) fn utility_icon(self) -> Hsla {
        self.muted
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
        .line_height(px(size * 1.45))
        .child(value.into())
}

pub(super) fn hint(key: L10nKey, c: Colors) -> Div {
    text(t(key), 11.)
        .line_height(px(16.5))
        .min_h(px(16.5))
        .mt(px(5.))
        .text_color(c.muted)
}

pub(super) fn pill(label: impl Into<SharedString>, bg: Hsla, fg: Hsla) -> Div {
    h_flex()
        .flex_shrink_0()
        .items_center()
        .h(px(20.))
        .px(px(7.))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_size(px(10.5))
        .font_weight(FontWeight::MEDIUM)
        .child(label.into())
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
        .gap(px(5.))
        .h(px(28.))
        .px(px(10.))
        .border_1()
        .border_color(if primary { c.on } else { c.button_edge })
        .rounded(px(7.))
        .bg(if primary { c.on } else { c.button })
        .text_color(if primary { c.on_fg } else { c.fg })
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .when(!disabled, |el| el.cursor_pointer())
        .when(disabled, |el| el.opacity(0.45))
        .role(gpui::Role::Button)
        .aria_label(label.clone())
        .when(!disabled, |el| {
            el.focusable()
                .focus_visible(move |style| focus_ring(style, true, c))
        })
        .child(label)
}

/// A vendor brand plate matching the sidebar's Rex-style two-layer 6:5 brand
/// card, with official light and dark palette tuning for every provider.
pub(super) fn brand_plate(icon: &str, mark: &str, size: f32, _radius: f32, c: Colors) -> Div {
    crate::ui::sidebar_brand::provider_rex_card(icon, mark, size, c.dark)
}

pub(super) fn focus_ring<E: Styled>(element: E, focused: bool, c: Colors) -> E {
    if focused {
        element.shadow(vec![
            gpui::BoxShadow {
                color: c.accent,
                offset: gpui::point(gpui::px(0.), gpui::px(0.)),
                blur_radius: gpui::px(0.),
                spread_radius: gpui::px(2.),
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
        .py(px(5.))
        .text_size(px(if mono { 11.5 } else { 12.5 }))
        .line_height(px(18.))
        .when(mono, |input| input.font_family("Cascadia Code"))
        .text_color(c.fg)
        .map(|input| gpui::Styled::h(input, px(30.)))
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

fn provider_row_subtitle(provider: &Provider) -> (Option<bool>, String) {
    let models = t_fmt(
        L10nKey::ProvidersModelCount,
        &[("count", &provider.models.len().to_string())],
    );
    if !provider.enabled {
        return (
            None,
            format!("{} · {}", t(L10nKey::ProvidersStatusDisabled), models),
        );
    }
    if provider.key.trim().is_empty() {
        return (
            Some(false),
            format!("{} · {}", t(L10nKey::ProvidersMissingKey), models),
        );
    }
    let host = provider
        .domain()
        .unwrap_or_else(|| t(L10nKey::ProvidersMissingUrl).to_string());
    (Some(true), format!("{models} · {host}"))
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

        let c = Colors::new(cx);
        let records = state.store.records.clone();
        let editing = state.editing();

        let root = div()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            // Up and down walk the model list while the model search field holds focus.
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if !matches!(key, "up" | "down" | "home" | "end") {
                    return;
                }
                let model_focused = this
                    .active_settings()
                    .and_then(|s| s.providers.as_ref())
                    .is_some_and(|state| state.model.focus_handle(cx).is_focused(window));
                if model_focused {
                    this.move_settings_provider_model(key, window, cx);
                    cx.stop_propagation();
                }
            }));

        if records.is_empty() {
            return root.child(self.provider_empty_workspace(c, cx));
        }

        let narrow = width > 0. && width < 620.;
        let dir_w = if width > 0. && width < 780. {
            216.
        } else {
            256.
        };
        let detail_w = if narrow {
            width
        } else {
            (width - dir_w).max(320.)
        };

        let directory = self.provider_directory_rail(&records, narrow, dir_w, c, cx);
        let detail_pane = if editing {
            self.provider_detail(detail_w, window, cx)
        } else {
            self.provider_unselected_stage(&records, c, cx)
        };

        root.child(
            div()
                .flex()
                .when(narrow, |el| el.flex_col())
                .when(!narrow, |el| el.flex_row())
                .flex_1()
                .min_w_0()
                .min_h_0()
                .size_full()
                .child(directory)
                .child(detail_pane),
        )
    }

    fn provider_empty_workspace(&self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .debug_selector(|| "providers-list".into())
            .flex_1()
            .size_full()
            .items_center()
            .justify_center()
            .gap(px(14.))
            .p(px(32.))
            .child(brand_plate("", "AI", 44., 11., c))
            .child(
                text(t(L10nKey::ProvidersEmptyTitle), 15.)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.fg),
            )
            .child(
                action("providers-add", t(L10nKey::ProvidersAdd), true, c, false)
                    .debug_selector(|| "providers-add".into())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.add_new_settings_provider(window, cx);
                    })),
            )
            .into_any_element()
    }

    fn add_new_settings_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        let id = state.store.add(t(L10nKey::ProvidersNew));
        self.open_settings_provider(&id, window, cx);
    }

    fn provider_directory_rail(
        &self,
        records: &[Provider],
        narrow: bool,
        dir_w: f32,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();

        let add_btn = h_flex()
            .id("providers-add")
            .debug_selector(|| "providers-add".into())
            .h(px(26.))
            .px(px(9.))
            .gap(px(4.))
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .bg(c.on)
            .text_color(c.on_fg)
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .focusable()
            .role(gpui::Role::Button)
            .aria_label(t(L10nKey::ProvidersAdd))
            .hover(move |s| s.bg(c.primary_hover))
            .child(
                Icon::empty()
                    .path("icons/plus.svg")
                    .size(px(12.5))
                    .text_color(c.on_fg),
            )
            .child(t(L10nKey::ProvidersAddAction))
            .on_click(cx.listener(|this, _, window, cx| {
                this.add_new_settings_provider(window, cx);
            }));

        let head = h_flex()
            .flex_shrink_0()
            .h(px(50.))
            .px(px(14.))
            .items_center()
            .justify_between()
            .gap(px(8.))
            .border_b_1()
            .border_color(c.line)
            .child(
                div()
                    .truncate()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(c.fg)
                    .child(t(L10nKey::SettingsNavProviders)),
            )
            .child(add_btn);

        let mut list = v_flex()
            .id("providers-dir-list")
            .debug_selector(|| "providers-list".into())
            .track_scroll(&state.list_scroll)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(8.))
            .gap(px(2.));

        for provider in records {
            list = list.child(self.provider_dir_row(provider, c, cx));
        }

        let mut rail = v_flex()
            .flex_shrink_0()
            .bg(c.rail)
            .min_h_0()
            .child(head)
            .child(list);

        if narrow {
            rail = rail
                .w_full()
                .max_h(px(200.))
                .border_b_1()
                .border_color(c.line);
        } else {
            rail = rail.w(px(dir_w)).h_full().border_r_1().border_color(c.line);
        }

        if self.provider_sync_blocked() && !state.editing() {
            rail = rail.child(
                div().p(px(8.)).border_t_1().border_color(c.line).child(
                    action(
                        "providers-retry-sync",
                        t(L10nKey::ProvidersRetrySync),
                        false,
                        c,
                        false,
                    )
                    .debug_selector(|| "providers-retry-sync".into())
                    .w_full()
                    .on_click(cx.listener(|this, _, _window, cx| {
                        this.retry_settings_provider_sync(cx);
                    })),
                ),
            );
        }

        rail.into_any_element()
    }

    fn provider_dir_row(&self, p: &Provider, c: Colors, cx: &mut Context<Self>) -> Stateful<Div> {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let active_id = state
            .store
            .editor
            .as_deref()
            .or(state.store.selection.as_deref());
        let selected = active_id == Some(p.id.as_str());
        let dirty = state.store.is_record_dirty(&p.id);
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

        let display_name = if p.name.trim().is_empty() {
            t(L10nKey::ProvidersNew).to_string()
        } else {
            p.name.clone()
        };
        let (status_kind, subtitle) = provider_row_subtitle(p);
        let dot_color = match status_kind {
            Some(true) => c.ok,
            Some(false) => c.warn,
            None => c.muted.opacity(0.6),
        };

        div()
            .id(SharedString::from(format!("provider-row-{id}")))
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(48.))
            .flex_shrink_0()
            .pl(px(6.))
            .pr(px(8.))
            .py(px(4.))
            .rounded(px(10.))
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
                        if selected { c.selected } else { c.hover },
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
                    .py(px(3.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .focusable()
                    .role(gpui::Role::Button)
                    .aria_label(display_name.clone())
                    .aria_selected(selected)
                    .focus_visible(move |style| focus_ring(style, true, c))
                    .when(!p.enabled, |el| el.opacity(0.58))
                    .child(brand_plate(&p.icon, &p.mark, 30., 8., c))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .line_height(px(16.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(c.fg)
                                            .child(display_name.clone()),
                                    )
                                    .when(dirty, |row| {
                                        row.child(
                                            div()
                                                .flex_shrink_0()
                                                .size(px(6.))
                                                .rounded_full()
                                                .bg(c.warn),
                                        )
                                    }),
                            )
                            .child(
                                h_flex()
                                    .min_w_0()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .size(px(5.5))
                                            .rounded_full()
                                            .bg(dot_color),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(10.5))
                                            .line_height(px(14.))
                                            .text_color(c.muted)
                                            .child(subtitle),
                                    ),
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
                    .justify_center()
                    .w(px(30.))
                    .h(hit_size(cx))
                    .flex_shrink_0()
                    .rounded(px(6.))
                    .role(gpui::Role::Switch)
                    .aria_label(display_name)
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
                            .w(px(30.))
                            .h(px(17.))
                            .p(px(2.))
                            .rounded_full()
                            .bg(blend(c.switch_off, c.on, toggle_progress))
                            .child(
                                div()
                                    .size(px(13.))
                                    .relative()
                                    .left(px(toggle_progress * 13.))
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

    fn provider_unselected_stage(
        &self,
        records: &[Provider],
        c: Colors,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let target = state
            .store
            .selection
            .as_deref()
            .and_then(|id| records.iter().find(|r| r.id == id))
            .or_else(|| records.first());

        let mut panel = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .items_center()
            .justify_center()
            .gap(px(12.))
            .p(px(28.));

        if let Some(message) = &state.message {
            panel = panel.child(
                div()
                    .px(px(12.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(c.accent_soft)
                    .text_size(px(12.))
                    .text_color(c.accent)
                    .child(message.clone()),
            );
        }

        if let Some(provider) = target {
            let open_id = provider.id.clone();
            let name = if provider.name.trim().is_empty() {
                t(L10nKey::ProvidersNew).to_string()
            } else {
                provider.name.clone()
            };
            panel = panel
                .child(brand_plate(&provider.icon, &provider.mark, 40., 10., c))
                .child(
                    text(t(L10nKey::ProvidersSelectPrompt), 12.5)
                        .text_color(c.muted)
                        .text_center(),
                )
                .child(
                    action("provider-reopen-selected", name, false, c, false).on_click(
                        cx.listener(move |this, _, window, cx| {
                            this.open_settings_provider(&open_id, window, cx);
                        }),
                    ),
                );
        }

        panel.into_any_element()
    }
}
