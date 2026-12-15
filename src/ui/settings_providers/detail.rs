use super::motion::{Segment, SegmentPose};
use super::view::{Colors, action, brand_plate, focus_ring, hit_size, input, pill, ui_px as px};
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable as _, FontWeight, MouseButton,
    SharedString, Window, div, prelude::*,
};
use gpui_component::input::InputState;
use gpui_component::{Icon, h_flex, v_flex};
use std::time::Instant;

fn capacity_labels(draft: &super::model::Provider, field: &str) -> Vec<String> {
    let standard = match field {
        "context" => 2,
        "compression" => 4,
        _ => 3,
    };
    draft
        .segment_values(field)
        .into_iter()
        .enumerate()
        .map(|(index, value)| {
            if index >= standard {
                return t_fmt(L10nKey::ProvidersCurrentValue, &[("value", &value)]);
            }
            match value.as_str() {
                "auto" => t(L10nKey::ProvidersAuto).into(),
                "200k" | "200000" => "200K".into(),
                "400000" => "400K".into(),
                "1m" | "1000000" => "1M".into(),
                "16000" => "16K".into(),
                "32000" => "32K".into(),
                "64000" => "64K".into(),
                _ => value,
            }
        })
        .collect()
}

fn kv_row(
    label: impl Into<SharedString>,
    control: AnyElement,
    narrow: bool,
    first: bool,
    c: Colors,
) -> Div {
    div()
        .flex()
        .when(narrow, |el| el.flex_col().gap(px(6.)))
        .when(!narrow, |el| el.flex_row().items_center().gap(px(14.)))
        .min_h(px(48.))
        .px(px(16.))
        .py(px(8.))
        .when(!first, |el| el.border_t_1().border_color(c.line))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(c.muted)
                .flex_shrink_0()
                .when(!narrow, |el| el.w(px(84.)))
                .child(label.into()),
        )
        .child(div().flex_1().min_w_0().child(control))
}

fn section_card(c: Colors) -> Div {
    v_flex()
        .w_full()
        .rounded(px(12.))
        .bg(c.bg)
        .border_1()
        .border_color(c.edge)
        .overflow_hidden()
}

impl Tty7App {
    pub(super) fn provider_detail(
        &self,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let Some(draft) = state.store.draft().or(state.exit_snapshot.as_ref()) else {
            return div().flex_1().into_any_element();
        };
        let c = Colors::new(cx);
        let disabled = state.store.closing;
        let builtin = draft.source.is_builtin();
        let narrow = width > 0. && width < 460.;
        // The segmented controls live inside the card's control column: the card
        // is capped at 720, then loses its 1px border and 16px row padding. In
        // the wide layout the label column (84px) and its 14px gap sit beside
        // the control; the narrow layout stacks them.
        let card_w = (width - if narrow { 32. } else { 56. }).min(720.);
        let seg_avail = if narrow {
            (card_w - 34.).max(120.)
        } else {
            (card_w - 34. - 84. - 14.).max(120.)
        };

        let api = draft.api;
        let display_name = if draft.name.trim().is_empty() {
            t(L10nKey::ProvidersNew).to_string()
        } else {
            draft.name.clone()
        };

        // Hero clickable brand plate + icon picker popover
        let hero_icon = div()
            .relative()
            .flex_shrink_0()
            .track_focus(&state.icon_group)
            .child(
                div()
                    .id("provider-detail-icon")
                    .rounded(px(10.))
                    .role(gpui::Role::Button)
                    .aria_label(t(L10nKey::ProvidersChooseIcon))
                    .aria_expanded(state.icon_open)
                    .when(!disabled && !builtin, |el| {
                        el.cursor_pointer()
                            .track_focus(&state.icon_trigger)
                            .focus_visible(move |style| focus_ring(style, true, c))
                            .hover(move |s| {
                                s.shadow(vec![gpui::BoxShadow {
                                    color: c.accent.opacity(0.45),
                                    offset: gpui::point(gpui::px(0.), gpui::px(0.)),
                                    blur_radius: gpui::px(0.),
                                    spread_radius: gpui::px(2.),
                                    inset: false,
                                }])
                            })
                    })
                    .child(brand_plate(&draft.icon, &draft.mark, 44., 10., c))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if builtin || disabled {
                            return;
                        }
                        if let Some(state) = this
                            .active_settings_mut()
                            .and_then(|s| s.providers.as_mut())
                        {
                            if state.store.closing {
                                return;
                            }
                            state.icon_open = !state.icon_open;
                            if state.icon_open {
                                let selected = state.store.draft().map_or(0, |draft| {
                                    [
                                        "", "claude", "openai", "gemini", "deepseek", "qwen",
                                        "kimi", "grok", "zhipu", "pi",
                                    ]
                                    .iter()
                                    .position(|icon| *icon == draft.icon)
                                    .unwrap_or(0)
                                });
                                state.icon_focus[selected].focus(window, cx);
                                state.icon_motion.enter_popover(
                                    !crate::ui::tab_strip::badge_motion_enabled(),
                                    Instant::now(),
                                );
                            }
                        }
                        this.animate_settings_providers(window, cx);
                        cx.notify();
                    })),
            )
            .when(state.icon_open, |el| {
                el.child(super::clipped_overlay::clipped_overlay(
                    self.provider_icons(c, cx),
                ))
            });

        // Hero right-side contextual action
        let hero_action = if builtin {
            action(
                "provider-secondary",
                t(L10nKey::ProvidersSaveCustom),
                false,
                c,
                disabled,
            )
            .hover(move |s| s.bg(c.hover))
            .on_click(cx.listener(move |this, _, window, cx| {
                if disabled {
                    return;
                }
                this.sync_settings_provider_inputs(cx);
                let id = this
                    .active_settings_mut()
                    .and_then(|s| s.providers.as_mut())
                    .and_then(|state| state.store.copy_custom());
                if let Some(id) = id {
                    this.open_settings_provider(&id, window, cx);
                }
            }))
        } else {
            action("provider-secondary", t(L10nKey::Delete), false, c, disabled)
                .border_0()
                .bg(gpui::transparent_black())
                .text_color(c.danger)
                .hover(move |s| s.bg(c.danger_soft))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if disabled {
                        return;
                    }
                    let id = this
                        .active_settings()
                        .and_then(|s| s.providers.as_ref())
                        .and_then(|state| state.store.editor.clone());
                    if let Some(id) = id {
                        this.change_settings_provider(id, true, window, cx);
                    }
                }))
        };

        let hero = h_flex()
            .w_full()
            .items_center()
            .gap(px(14.))
            .child(hero_icon)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .w_full()
                            .min_w_0()
                            .truncate()
                            .text_size(px(18.))
                            .line_height(px(23.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(c.fg)
                            .child(display_name),
                    )
                    .when(builtin, |row| {
                        row.child(pill(
                            t(L10nKey::ProvidersStatusBuiltin),
                            c.raised,
                            c.muted,
                        ))
                    }),
            )
            .child(hero_action);

        // Card 1: Connection & Credentials
        let name_box = div()
            .w_full()
            .h(px(32.))
            .flex()
            .items_center()
            .border_1()
            .border_color(c.input_edge)
            .rounded(px(7.))
            .bg(c.input)
            .overflow_hidden()
            .when(builtin, |el| el.opacity(0.72))
            .map(|el| {
                focus_ring(
                    el,
                    !disabled && !builtin && state.name.focus_handle(cx).is_focused(window),
                    c,
                )
            })
            .child(input(&state.name, false, disabled || builtin, c));

        let api_seg = self.provider_segments(
            "api",
            &super::view::API_LABELS,
            api,
            narrow,
            false,
            disabled || builtin,
            seg_avail,
            c,
            window,
            cx,
        );
        let url_box =
            self.provider_input_box(&state.url, "url", false, disabled || builtin, c, window, cx);
        let key_box = self.provider_input_box(&state.key, "key", true, disabled, c, window, cx);

        let connection_section = v_flex()
            .w_full()
            .gap(px(7.))
            .child(
                div()
                    .px(px(4.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.muted)
                    .child(t(L10nKey::ProvidersConnectionCredentials)),
            )
            .child(
                section_card(c)
                    .child(kv_row(
                        t(L10nKey::ProvidersName),
                        name_box.into_any_element(),
                        narrow,
                        true,
                        c,
                    ))
                    .child(kv_row("API", api_seg.into_any_element(), narrow, false, c))
                    .child(kv_row(
                        t(L10nKey::ProvidersBaseUrl),
                        url_box.into_any_element(),
                        narrow,
                        false,
                        c,
                    ))
                    .child(kv_row(
                        t(L10nKey::ProvidersKey),
                        key_box.into_any_element(),
                        narrow,
                        false,
                        c,
                    )),
            );

        // Card 2: Models (First-Class Card, NO right-side thinking button)
        let loading = state.queries.contains_key(&draft.id);
        let catalog_count = state.store.catalog().map(|items| items.len());
        let selected_count_label = t_fmt(
            L10nKey::ProvidersSelectedCount,
            &[("count", &draft.models.len().to_string())],
        );
        let models_count_text = match catalog_count {
            Some(total) => format!(
                "{selected_count_label} / {}",
                t_fmt(
                    L10nKey::ProvidersCachedCount,
                    &[("count", &total.to_string())]
                )
            ),
            None => selected_count_label,
        };

        let refresh_btn = h_flex()
            .id("provider-refresh-models")
            .h(px(26.))
            .px(px(9.))
            .gap(px(5.))
            .items_center()
            .justify_center()
            .rounded(px(7.))
            .bg(c.button)
            .border_1()
            .border_color(c.button_edge)
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(c.fg)
            .role(gpui::Role::Button)
            .aria_label(t(L10nKey::ProvidersRefresh))
            .when(!disabled && !loading, |el| {
                el.focusable()
                    .cursor_pointer()
                    .focus_visible(move |style| focus_ring(style, true, c))
                    .hover(move |s| s.bg(c.hover))
            })
            .when(disabled || loading, |el| el.opacity(0.45))
            .child(
                Icon::empty()
                    .path("icons/refresh.svg")
                    .size(px(13.))
                    .text_color(c.muted),
            )
            .child(t(if loading {
                L10nKey::ProvidersQueryLoading
            } else {
                L10nKey::ProvidersRefresh
            }))
            .on_click(cx.listener(move |this, _, window, cx| {
                if !disabled && !loading {
                    this.refresh_settings_provider_models(window, cx);
                }
            }));

        let models_section = v_flex()
            .w_full()
            .gap(px(7.))
            .child(
                h_flex()
                    .w_full()
                    .px(px(4.))
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(c.muted)
                                    .child(t(L10nKey::ProvidersModelsGroup)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(c.muted.opacity(0.72))
                                    .child(models_count_text),
                            ),
                    )
                    .child(refresh_btn),
            )
            .child(self.provider_models_card(disabled, c, window, cx));

        // Card 3: Context & Capacity
        let ctx_labels = capacity_labels(draft, "context");
        let comp_labels = capacity_labels(draft, "compression");
        let out_labels = capacity_labels(draft, "output");
        let ctx_seg = self.provider_segments(
            "context",
            &ctx_labels.iter().map(String::as_str).collect::<Vec<_>>(),
            draft.segment_index("context"),
            narrow,
            true,
            disabled || builtin,
            seg_avail,
            c,
            window,
            cx,
        );
        let comp_seg = self.provider_segments(
            "compression",
            &comp_labels.iter().map(String::as_str).collect::<Vec<_>>(),
            draft.segment_index("compression"),
            narrow,
            true,
            disabled,
            seg_avail,
            c,
            window,
            cx,
        );
        let out_seg = self.provider_segments(
            "output",
            &out_labels.iter().map(String::as_str).collect::<Vec<_>>(),
            draft.segment_index("output"),
            narrow,
            true,
            disabled,
            seg_avail,
            c,
            window,
            cx,
        );

        let cap_card = section_card(c)
            .child(kv_row(
                t(L10nKey::ProvidersContextSize),
                ctx_seg.into_any_element(),
                narrow,
                true,
                c,
            ))
            .child(kv_row(
                t(L10nKey::ProvidersCompression),
                comp_seg.into_any_element(),
                narrow,
                false,
                c,
            ))
            .child(kv_row(
                t(L10nKey::ProvidersOutput),
                out_seg.into_any_element(),
                narrow,
                false,
                c,
            ))
            .when_some(draft.capacity_error(), |card, _| {
                card.child(
                    div()
                        .px(px(16.))
                        .py(px(9.))
                        .border_t_1()
                        .border_color(c.line)
                        .bg(c.danger_soft)
                        .text_size(px(11.5))
                        .text_color(c.danger)
                        .child(t(L10nKey::ProvidersInvalidCapacity)),
                )
            });

        let capacity_section = v_flex()
            .w_full()
            .gap(px(7.))
            .child(
                div()
                    .px(px(4.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(c.muted)
                    .child(t(L10nKey::ProvidersCapacityGroup)),
            )
            .child(cap_card);

        // Scrollable detail reading column
        let scroll_content = div()
            .id("provider-detail-scroll")
            .track_scroll(&state.detail_scroll)
            .flex_1()
            .min_h_0()
            .size_full()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .px(px(if narrow { 16. } else { 28. }))
                    .pt(px(22.))
                    .pb(px(92.))
                    .child(
                        v_flex()
                            .w_full()
                            .max_w(px(720.))
                            .mx_auto()
                            .gap(px(20.))
                            .child(hero)
                            .child(connection_section)
                            .child(models_section)
                            .child(capacity_section),
                    ),
            );

        // Floating Bottom Save Bar (shown when dirty, feedback message present, or sync blocked)
        let dirty = state.store.editor_dirty();
        let sync_blocked = self.provider_sync_blocked();
        let show_bar = dirty || state.message.is_some() || sync_blocked;
        let feedback = state
            .message
            .clone()
            .unwrap_or_else(|| t(state.feedback_key()).to_string());

        let save_bar = show_bar.then(|| {
            let mut bar = h_flex()
                .occlude()
                .items_center()
                .gap(px(8.))
                .pl(px(14.))
                .pr(px(8.))
                .py(px(7.))
                .rounded(px(12.))
                .bg(c.bg)
                .border_1()
                .border_color(c.edge)
                .shadow_lg()
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(8.))
                        .mr(px(4.))
                        .when(dirty || sync_blocked, |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .size(px(6.5))
                                    .rounded_full()
                                    .bg(if sync_blocked { c.danger } else { c.warn }),
                            )
                        })
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if sync_blocked { c.danger } else { c.fg })
                                .child(feedback),
                        ),
                );

            if sync_blocked {
                bar = bar.child(
                    action(
                        "provider-retry-sync",
                        t(L10nKey::ProvidersRetrySync),
                        false,
                        c,
                        disabled,
                    )
                    .hover(move |s| s.bg(c.hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !disabled {
                            this.retry_settings_provider_sync(cx);
                        }
                    })),
                );
            }

            if dirty {
                bar = bar
                    .child(
                        action(
                            "provider-cancel",
                            t(L10nKey::ProvidersCancel),
                            false,
                            c,
                            disabled,
                        )
                        .border_0()
                        .bg(gpui::transparent_black())
                        .text_color(c.muted)
                        .hover(move |s| s.bg(c.hover).text_color(c.fg))
                        .when(cfg!(test), |el| {
                            el.debug_selector(|| "provider-cancel".into())
                        })
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if !disabled {
                                    this.close_settings_provider(true, window, cx);
                                }
                            },
                        )),
                    )
                    .child(
                        action(
                            "provider-save",
                            t(L10nKey::ProvidersSave),
                            true,
                            c,
                            disabled,
                        )
                        .hover(move |s| s.bg(c.primary_hover))
                        .when(cfg!(test), |el| {
                            el.debug_selector(|| "provider-save".into())
                        })
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if !disabled {
                                    this.save_settings_provider(window, cx);
                                }
                            },
                        )),
                    );
            }

            div()
                .absolute()
                .bottom(px(18.))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .px(px(16.))
                .child(bar)
        });

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .size_full()
            .child(scroll_content)
            .children(save_bar)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn provider_input_box(
        &self,
        entity: &Entity<InputState>,
        field: &'static str,
        reveal: bool,
        disabled: bool,
        c: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        let copy = entity.clone();
        div()
            .id(SharedString::from(format!("provider-input-{field}")))
            .when(cfg!(test), |el| {
                el.debug_selector(move || format!("provider-input-{field}").into())
            })
            .flex()
            .items_center()
            .w_full()
            .min_w_0()
            .border_1()
            .border_color(c.input_edge)
            .h(px(32.))
            .min_h(gpui::px(26.))
            .flex_shrink_0()
            .rounded(px(7.))
            .bg(c.input)
            .overflow_hidden()
            .when(disabled, |el| el.opacity(0.72))
            .map(|el| {
                focus_ring(
                    el,
                    !disabled && entity.focus_handle(cx).is_focused(window),
                    c,
                )
            })
            .child(input(entity, true, disabled, c).font_family("Cascadia Code"))
            .when(reveal, |el| {
                el.child(
                    div()
                        .id("provider-reveal-key")
                        .when(cfg!(test), |el| {
                            el.debug_selector(|| "provider-reveal-key".into())
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(hit_size(cx))
                        .flex_shrink_0()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(t(L10nKey::ProvidersKey))
                        .when(!disabled, |el| {
                            el.focusable()
                                .focus_visible(move |style| style.bg(c.selected))
                                .hover(move |s| s.bg(c.hover))
                        })
                        .child(
                            Icon::empty()
                                .path("icons/eye.svg")
                                .size(px(14.))
                                .text_color(c.utility_icon()),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if disabled {
                                return;
                            }
                            if let Some(state) = this
                                .active_settings_mut()
                                .and_then(|s| s.providers.as_mut())
                            {
                                if !state.store.closing {
                                    state.revealed = !state.revealed;
                                    let masked = !state.revealed;
                                    state.key.update(cx, |input, cx| {
                                        input.set_masked(masked, window, cx)
                                    });
                                }
                            }
                            cx.notify();
                        })),
                )
            })
            .child(
                div()
                    .id(SharedString::from(format!("provider-copy-{field}")))
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(hit_size(cx))
                    .flex_shrink_0()
                    .rounded(px(5.))
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(format!("{} {field}", t(L10nKey::ProvidersCopied)))
                    .focusable()
                    .focus_visible(move |style| style.bg(c.selected))
                    .hover(move |s| s.bg(c.hover))
                    .child(
                        Icon::empty()
                            .path("icons/copy.svg")
                            .size(px(13.5))
                            .text_color(c.utility_icon()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            copy.read(cx).value().to_string(),
                        ));
                        if let Some(state) = this
                            .active_settings_mut()
                            .and_then(|s| s.providers.as_mut())
                        {
                            state.feedback = Some(L10nKey::ProvidersCopied);
                        }
                        cx.notify();
                    })),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn provider_segments(
        &self,
        field: &'static str,
        labels: &[&str],
        selected: usize,
        small: bool,
        capacity: bool,
        disabled: bool,
        available: f32,
        c: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let font = gpui::font("Segoe UI");
        let scale = f32::from(window.rem_size()) / crate::core::config::UI_FONT_SIZE_DEFAULT;
        let padding = if !capacity {
            if small { 10. } else { 18. }
        } else if small {
            8.
        } else {
            11.
        };
        let floor = if capacity { 56. } else { 72. };
        let mut widths: Vec<f32> = labels
            .iter()
            .map(|label| {
                (crate::ui::tab_strip::measure_text(
                    window.text_system(),
                    &font,
                    11.5 * scale,
                    label,
                ) / scale
                    + padding * 2.)
                    .max(floor)
            })
            .collect();
        // A segmented control is a single row. When the labels' natural width
        // exceeds the control column, shrink them proportionally instead of
        // wrapping a button onto a second line; for the API switcher, fill the
        // full control width so the three protocol labels breathe comfortably.
        let gaps = 2. * (labels.len().saturating_sub(1)) as f32;
        let track = (available - 6.).max(floor * labels.len() as f32 + gaps);
        let intrinsic = widths.iter().sum::<f32>();
        let usable = (track - gaps).max(floor * labels.len() as f32);
        if intrinsic > usable {
            let scale = usable / intrinsic;
            for width in &mut widths {
                *width = (*width * scale).max(floor);
            }
        } else if !capacity && !widths.is_empty() {
            let extra = (usable - intrinsic) / widths.len() as f32;
            for width in &mut widths {
                *width += extra;
            }
        }
        let group_width = (widths.iter().sum::<f32>() + gaps + 6.).min(track);
        let mut x = 3.;
        let poses: Vec<_> = widths
            .iter()
            .map(|width| {
                let pose = SegmentPose {
                    x,
                    y: 3.,
                    width: *width,
                };
                x += width + 2.;
                pose
            })
            .collect();
        let now = Instant::now();
        let active = poses[selected];
        let mut segments = state.segments.borrow_mut();
        let segment = segments
            .entry(field)
            .or_insert_with(|| Segment::settled(active));
        if segment.target() != active {
            segment.retarget(active, !crate::ui::tab_strip::badge_motion_enabled(), now);
        }
        let pose = segment.sample(now);
        if segment.running(now) {
            window.request_animation_frame();
        }
        drop(segments);
        let count = labels.len();
        div()
            .relative()
            .flex()
            .flex_nowrap()
            .gap(px(2.))
            .p(px(3.))
            .w(px(group_width))
            .min_h(px(32.))
            .rounded(px(8.))
            .bg(c.segment_bg)
            .when(disabled, |el| el.opacity(0.65))
            .child(
                div()
                    .absolute()
                    .left(px(pose.x))
                    .top(px(pose.y))
                    .w(px(pose.width))
                    .h(px(26.))
                    .rounded(px(6.))
                    .bg(c.segment)
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::rgba(0x20202016).into(),
                        offset: gpui::point(gpui::px(0.), gpui::px(1.)),
                        blur_radius: gpui::px(3.),
                        spread_radius: gpui::px(0.),
                        inset: false,
                    }]),
            )
            .children(labels.iter().enumerate().map(|(index, label)| {
                let focus = state.segment_focus[field][index].clone();
                div()
                    .id((
                        SharedString::from(format!("provider-segment-{field}")),
                        index,
                    ))
                    .relative()
                    .w(px(widths[index]))
                    .h(px(26.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(padding))
                    .rounded(px(6.))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if index == selected {
                        c.segment_fg
                    } else {
                        c.muted
                    })
                    .when(!disabled, |el| el.cursor_pointer())
                    .role(gpui::Role::RadioButton)
                    .aria_label(label.to_string())
                    .aria_toggled(if index == selected {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .when(!disabled, |el| {
                        el.track_focus(&focus)
                            .tab_index(if index == selected { 0 } else { -1 })
                            .focus_visible(move |el| focus_ring(el, true, c))
                    })
                    .child(label.to_string())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !disabled {
                            this.select_settings_provider_segment(field, index, window, cx);
                        }
                    }))
                    .on_key_down(cx.listener(
                        move |this, event: &gpui::KeyDownEvent, window, cx| {
                            if disabled {
                                return;
                            }
                            let next = match event.keystroke.key.as_str() {
                                "right" | "down" => (index + 1) % count,
                                "left" | "up" => (index + count - 1) % count,
                                "home" => 0,
                                "end" => count - 1,
                                _ => return,
                            };
                            this.select_settings_provider_segment(field, next, window, cx);
                            cx.stop_propagation();
                        },
                    ))
            }))
    }

    fn select_settings_provider_segment(
        &mut self,
        field: &'static str,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        if state.store.closing {
            return;
        }
        if state
            .store
            .draft()
            .is_some_and(|draft| draft.source.is_builtin() && matches!(field, "api" | "context"))
        {
            return;
        }
        if field == "api" && state.store.draft().is_some_and(|draft| draft.api != index) {
            if let Some(id) = state.store.editor.as_ref() {
                state.queries.remove(id);
                state.model_status.remove(id);
            }
        }
        if let Some(draft) = state.store.draft_mut() {
            draft.select_segment(field, index);
        }
        state.segment_focus[field][index].focus(window, cx);
        state.feedback = Some(L10nKey::ProvidersDirty);
        state.message = None;
        self.animate_settings_providers(window, cx);
        cx.notify();
    }

    fn provider_icons(&self, c: Colors, cx: &mut Context<Self>) -> AnyElement {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let Some(draft) = state.store.draft() else {
            return div().into_any_element();
        };
        let choices = [
            ("", t(L10nKey::ProvidersDefaultIcon)),
            ("claude", "Anthropic"),
            ("openai", "OpenAI"),
            ("gemini", "Gemini"),
            ("deepseek", "DeepSeek"),
            ("qwen", "Qwen"),
            ("kimi", "Kimi"),
            ("grok", "Grok"),
            ("zhipu", "智谱"),
            ("pi", "Pi"),
        ];
        div()
            .occlude()
            .absolute()
            .top(px(46.))
            .left(px(state.icon_motion.sample(Instant::now()).1))
            .w(px(292.))
            .p(px(10.))
            .border_1()
            .border_color(c.edge)
            .rounded(px(12.))
            .bg(c.bg)
            .shadow_lg()
            .opacity(state.icon_motion.sample(Instant::now()).0)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if let Some(state) = this
                    .active_settings_mut()
                    .and_then(|s| s.providers.as_mut())
                {
                    if state.store.closing {
                        return;
                    }
                    state.icon_open = false;
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(
                        choices
                            .into_iter()
                            .enumerate()
                            .map(|(index, (icon, label))| {
                                let selected = draft.icon == icon;
                                v_flex()
                                    .id(("provider-icon-choice", index))
                                    .w(px(50.))
                                    .py(px(6.))
                                    .gap(px(4.))
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(9.))
                                    .border_1()
                                    .border_color(if selected {
                                        c.accent.opacity(0.55)
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .bg(if selected {
                                        c.accent_soft
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .cursor_pointer()
                                    .role(gpui::Role::Button)
                                    .aria_label(format!(
                                        "{} {label}",
                                        t(L10nKey::ProvidersChooseIcon)
                                    ))
                                    .aria_toggled(if selected {
                                        gpui::Toggled::True
                                    } else {
                                        gpui::Toggled::False
                                    })
                                    .hover(move |s| {
                                        s.bg(if selected { c.accent_soft } else { c.hover })
                                    })
                                    .when(!state.store.closing, |el| {
                                        el.track_focus(&state.icon_focus[index]).focus_visible(
                                            move |style| style.border_color(c.accent),
                                        )
                                    })
                                    .child(brand_plate(icon, &draft.mark, 28., 7., c))
                                    .child(
                                        div()
                                            .w_full()
                                            .px(px(2.))
                                            .truncate()
                                            .text_center()
                                            .text_size(px(9.5))
                                            .text_color(if selected { c.fg } else { c.muted })
                                            .child(label),
                                    )
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(state) = this
                                            .active_settings_mut()
                                            .and_then(|s| s.providers.as_mut())
                                        {
                                            if state.store.closing {
                                                return;
                                            }
                                            if let Some(draft) = state.store.draft_mut() {
                                                if draft.source.is_builtin() {
                                                    return;
                                                }
                                                draft.icon = icon.into();
                                            }
                                            state.icon_open = false;
                                            state.icon_trigger.focus(window, cx);
                                            state.feedback = Some(L10nKey::ProvidersDirty);
                                        }
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
            .into_any_element()
    }
}
