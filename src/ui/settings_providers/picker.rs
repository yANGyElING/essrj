use super::view::{Colors, focus_ring, input, pill, text, ui_px as px};
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use gpui::{Context, Focusable as _, FontWeight, Window, div, prelude::*};
use gpui_component::{Icon, IconName, h_flex, v_flex};

impl Tty7App {
    pub(super) fn provider_models_card(
        &self,
        disabled: bool,
        c: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let Some(draft) = state.store.draft().or(state.exit_snapshot.as_ref()) else {
            return div().into_any_element();
        };

        let query = state.model.read(cx).value().to_string();
        let candidates = state.model_candidates(&query);
        let catalog = state.store.catalog();
        let loading = state.queries.contains_key(&draft.id);
        let selected_count = t_fmt(
            L10nKey::ProvidersSelectedCount,
            &[("count", &draft.models.len().to_string())],
        );
        let empty_key = if state.model_selected_only || !query.trim().is_empty() {
            L10nKey::ProvidersEmptyCandidates
        } else if catalog.is_none() {
            L10nKey::ProvidersCatalogMissing
        } else {
            L10nKey::ProvidersQueryEmpty
        };
        let manual = query.trim().to_string();
        let can_add = !state.model_selected_only
            && !manual.is_empty()
            && !draft.models.contains(&manual)
            && !catalog.is_some_and(|items| items.contains(&manual));

        // Detect whether a row matches the currently active sidebar route.
        let rows = self.provider_rows(cx);
        let live_route = self
            .current_route(&rows, cx)
            .map(|(row, model)| (row.id.to_string(), model));

        // Toolbar: search input + All / Selected filter pills
        let search_box = h_flex()
            .flex_1()
            .min_w_0()
            .h(px(32.))
            .px(px(10.))
            .gap(px(8.))
            .items_center()
            .rounded(px(7.))
            .bg(c.input)
            .border_1()
            .border_color(c.input_edge)
            .map(|el| {
                focus_ring(
                    el,
                    !disabled && state.model.focus_handle(cx).is_focused(window),
                    c,
                )
            })
            .child(
                Icon::empty()
                    .path("icons/search.svg")
                    .size(px(14.))
                    .text_color(c.muted),
            )
            .child(
                div()
                    .id("provider-model-search")
                    .flex_1()
                    .min_w_0()
                    .h(px(26.))
                    .when(cfg!(test), |el| {
                        el.debug_selector(|| "provider-model-search".into())
                    })
                    .child(
                        input(&state.model, true, disabled, c)
                            .map(|input| gpui::Styled::h(input, px(26.)))
                            .px_0()
                            .py_0()
                            .font_family("Cascadia Code")
                            .text_size(px(12.))
                            .line_height(px(18.)),
                    ),
            )
            .when(!query.is_empty() && !disabled, |box_el| {
                box_el.child(
                    div()
                        .id("provider-model-search-clear")
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(20.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_color(c.muted)
                        .hover(move |s| s.bg(c.hover).text_color(c.fg))
                        .child(Icon::new(IconName::Close).size(px(12.)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(state) = this
                                .active_settings_mut()
                                .and_then(|s| s.providers.as_mut())
                            {
                                state.model.update(cx, |input, cx| {
                                    input.set_value(String::new(), window, cx);
                                    input.focus(window, cx);
                                });
                            }
                            cx.notify();
                        })),
                )
            });

        let filter_pills = h_flex()
            .flex_shrink_0()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(7.))
            .bg(c.segment_bg)
            .children(
                [
                    (false, t(L10nKey::ProvidersAllModels).to_string()),
                    (true, selected_count),
                ]
                .into_iter()
                .map(|(selected_only, label)| {
                    let selected = state.model_selected_only == selected_only;
                    h_flex()
                        .id(if selected_only {
                            "provider-filter-selected"
                        } else {
                            "provider-filter-all"
                        })
                        .when(cfg!(test), |el| {
                            el.debug_selector(move || {
                                if selected_only {
                                    "provider-filter-selected"
                                } else {
                                    "provider-filter-all"
                                }
                                .into()
                            })
                        })
                        .h(px(24.))
                        .px(px(8.))
                        .items_center()
                        .justify_center()
                        .rounded(px(5.))
                        .text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if selected { c.segment_fg } else { c.muted })
                        .when(selected, |el| el.bg(c.segment).shadow_xs())
                        .role(gpui::Role::Button)
                        .aria_label(label.clone())
                        .aria_toggled(if selected {
                            gpui::Toggled::True
                        } else {
                            gpui::Toggled::False
                        })
                        .when(!disabled, |el| {
                            el.focusable()
                                .cursor_pointer()
                                .focus_visible(move |style| style.text_color(c.accent))
                                .when(!selected, |s| s.hover(move |h| h.text_color(c.fg)))
                        })
                        .child(label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !disabled {
                                this.filter_settings_provider_models(selected_only, window, cx);
                            }
                        }))
                }),
            );

        let toolbar = h_flex()
            .w_full()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .py(px(10.))
            .border_b_1()
            .border_color(c.line)
            .child(search_box)
            .child(filter_pills);

        // Scrollable model list (clean rows: checkbox + model ID + active/manual pills only)
        let options = v_flex()
            .id("provider-model-dropdown")
            .when(cfg!(test), |el| {
                el.debug_selector(|| "provider-model-options".into())
            })
            .max_h(px(320.))
            .overflow_y_scroll()
            .track_scroll(&state.candidate_scroll)
            .when(loading && catalog.is_none(), |el| {
                el.child(
                    v_flex()
                        .id("provider-model-loading")
                        .px(px(16.))
                        .py(px(12.))
                        .gap(px(10.))
                        .role(gpui::Role::Status)
                        .aria_label(t(L10nKey::ProvidersQueryLoading))
                        .children([0.68, 0.52, 0.60].into_iter().map(|width| {
                            div()
                                .h(px(12.))
                                .w(gpui::relative(width))
                                .rounded(px(5.))
                                .bg(c.hover)
                        })),
                )
            })
            .children(
                candidates
                    .iter()
                    .enumerate()
                    .map(|(index, (value, selected))| {
                        let selected = *selected;
                        let toggle_value = value.clone();
                        let active = state.model_active == Some(index);
                        let is_manual = catalog.is_some_and(|items| !items.contains(value));
                        let is_live = live_route
                            .as_ref()
                            .is_some_and(|(pid, m)| pid == &draft.id && m == value);
                        h_flex()
                            .id(("provider-model-option", index))
                            .when(cfg!(test), |el| {
                                el.debug_selector(move || {
                                    format!("provider-model-option-{index}").into()
                                })
                            })
                            .w_full()
                            .items_center()
                            .gap(px(10.))
                            .min_h(px(38.))
                            .px(px(14.))
                            .py(px(5.))
                            .when(index > 0, |el| el.border_t_1().border_color(c.line))
                            .role(gpui::Role::CheckBox)
                            .aria_label(value.clone())
                            .aria_toggled(if selected {
                                gpui::Toggled::True
                            } else {
                                gpui::Toggled::False
                            })
                            .when(!disabled, |el| {
                                el.focusable()
                                    .cursor_pointer()
                                    .focus_visible(move |style| style.bg(c.hover))
                                    .hover(move |style| style.bg(c.hover))
                            })
                            .when(active, |el| el.bg(c.hover))
                            .child(
                                div()
                                    .size(px(16.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(4.5))
                                    .border_1()
                                    .border_color(if selected { c.accent } else { c.edge })
                                    .bg(if selected { c.accent } else { c.input })
                                    .when(selected, |el| {
                                        el.child(
                                            Icon::new(IconName::Check)
                                                .size(px(11.))
                                                .text_color(c.on_fg),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family("Cascadia Code")
                                    .text_size(px(12.))
                                    .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                                    .text_color(if selected { c.checked } else { c.muted })
                                    .child(value.clone()),
                            )
                            .when(is_live, |row| {
                                row.child(pill(
                                    t(L10nKey::ProvidersCurrentRoute),
                                    c.accent_soft,
                                    c.accent,
                                ))
                            })
                            .when(is_manual, |row| {
                                row.child(pill(t(L10nKey::ProvidersManualModel), c.raised, c.muted))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !disabled {
                                    this.toggle_settings_provider_model(&toggle_value, window, cx);
                                }
                            }))
                    }),
            )
            .when(candidates.is_empty() && !loading, |el| {
                el.child(
                    v_flex()
                        .items_center()
                        .justify_center()
                        .gap(px(10.))
                        .px(px(16.))
                        .py(px(26.))
                        .child(text(t(empty_key), 12.).text_color(c.muted))
                        .when(
                            catalog.is_none()
                                && query.trim().is_empty()
                                && !state.model_selected_only,
                            |col| {
                                col.child(
                                    super::view::action(
                                        "provider-fetch-models",
                                        t(L10nKey::ProvidersRefresh),
                                        false,
                                        c,
                                        disabled,
                                    )
                                    .hover(move |s| s.bg(c.hover))
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            if !disabled {
                                                this.refresh_settings_provider_models(window, cx);
                                            }
                                        },
                                    )),
                                )
                            },
                        ),
                )
            });

        v_flex()
            .id("provider-model-picker")
            .track_focus(&state.model_group)
            .w_full()
            .rounded(px(12.))
            .bg(c.bg)
            .border_1()
            .border_color(c.edge)
            .overflow_hidden()
            .child(toolbar)
            .when_some(state.model_status.get(&draft.id), |card, status| {
                let empty =
                    catalog.is_some_and(Vec::is_empty) && status == t(L10nKey::ProvidersQueryEmpty);
                card.child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .px(px(14.))
                        .py(px(9.))
                        .border_b_1()
                        .border_color(c.line)
                        .when(!empty, |el| el.bg(c.danger_soft))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.))
                                .text_color(if empty { c.muted } else { c.danger })
                                .child(status.clone()),
                        )
                        .when(!empty && !loading, |row| {
                            row.child(
                                super::view::action(
                                    "provider-retry-models",
                                    t(L10nKey::ProvidersRefresh),
                                    false,
                                    c,
                                    disabled,
                                )
                                .hover(move |s| s.bg(c.hover))
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        if !disabled {
                                            this.refresh_settings_provider_models(window, cx);
                                        }
                                    },
                                )),
                            )
                        }),
                )
            })
            .child(options)
            .when(can_add, |card| {
                let add_label = t_fmt(L10nKey::ProvidersAddModel, &[("model", &manual)]);
                card.child(
                    h_flex()
                        .id("provider-create-model")
                        .w_full()
                        .min_h(px(40.))
                        .px(px(14.))
                        .py(px(6.))
                        .gap(px(8.))
                        .items_center()
                        .border_t_1()
                        .border_color(c.line)
                        .text_size(px(12.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(c.accent)
                        .role(gpui::Role::Button)
                        .aria_label(add_label.clone())
                        .when(!disabled, |el| {
                            el.focusable()
                                .cursor_pointer()
                                .focus_visible(move |style| style.bg(c.accent_soft))
                                .hover(move |style| style.bg(c.accent_soft))
                        })
                        .child(add_label)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !disabled {
                                this.add_settings_provider_model(&manual, window, cx);
                            }
                        })),
                )
            })
            .when(state.thinking_model.is_some(), |card| {
                card.child(self.provider_thinking(c, cx))
            })
            .into_any_element()
    }
}
