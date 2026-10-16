use super::view::{Colors, hit_margin, hit_size, input, text, ui_px as px};
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use gpui::{Context, Div, Focusable as _, MouseButton, Window, div, prelude::*};
use gpui_component::Icon;
use std::time::Instant;

fn model_summary(models: &[String]) -> String {
    if models.is_empty() {
        return t(L10nKey::ProvidersSelectModels).into();
    }
    let mut summary = models
        .iter()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if models.len() > 2 {
        summary.push_str(&t_fmt(
            L10nKey::ProvidersModelSummaryMore,
            &[("count", &models.len().to_string())],
        ));
    }
    summary
}

impl Tty7App {
    pub(super) fn provider_model_picker(
        &self,
        small: bool,
        disabled: bool,
        c: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let Some(draft) = state.store.draft().or(state.exit_snapshot.as_ref()) else {
            return div();
        };
        let query = state.model.read(cx).value().to_string();
        let candidates = state.model_candidates(&query);
        let catalog = state.store.catalog();
        let loading = state.queries.contains_key(&draft.id);
        let count = t_fmt(
            L10nKey::ProvidersSelectedCount,
            &[("count", &draft.models.len().to_string())],
        );
        let cache_status = if let Some(catalog) = catalog {
            t_fmt(
                L10nKey::ProvidersCachedCount,
                &[("count", &catalog.len().to_string())],
            )
        } else {
            t(if loading {
                L10nKey::ProvidersQueryLoading
            } else {
                L10nKey::ProvidersCatalogMissing
            })
            .into()
        };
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
        let options = div()
            .id("provider-model-dropdown")
            .when(cfg!(test), |el| {
                el.debug_selector(|| "provider-model-options".into())
            })
            .max_h(px(if small { 210. } else { 190. }))
            .overflow_y_scroll()
            .track_scroll(&state.candidate_scroll)
            .px(px(5.))
            .pb(px(5.))
            .when(loading && catalog.is_none(), |el| {
                el.child(
                    div()
                        .id("provider-model-loading")
                        .p(px(9.))
                        .role(gpui::Role::Status)
                        .aria_label(t(L10nKey::ProvidersQueryLoading))
                        .children([0.75, 0.56, 0.66].into_iter().map(|width| {
                            div()
                                .h(px(10.))
                                .w(gpui::relative(width))
                                .my(px(8.))
                                .rounded(px(3.))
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
                        let thinking_value = value.clone();
                        let active = state.model_active == Some(index);
                        div()
                            .id(("provider-model-option", index))
                            .when(cfg!(test), |el| {
                                el.debug_selector(move || {
                                    format!("provider-model-option-{index}").into()
                                })
                            })
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .min_h(px(30.))
                            .px(px(6.))
                            .py(px(4.))
                            .rounded(px(4.))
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
                                    .focus_visible(move |style| style.bg(c.raised))
                                    .hover(move |style| style.bg(c.raised))
                            })
                            .when(active, |el| el.bg(c.raised))
                            .child(
                                div()
                                    .size(px(14.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .border_1()
                                    .border_color(if selected { c.accent } else { c.edge })
                                    .rounded(px(3.))
                                    .bg(if selected { c.accent } else { c.button })
                                    .when(selected, |el| {
                                        el.child(
                                            Icon::empty()
                                                .path("icons/circle-check.svg")
                                                .size(px(13.))
                                                .text_color(c.on_fg),
                                        )
                                    }),
                            )
                            .child(
                                text(value.clone(), 11.)
                                    .font_family("Cascadia Code")
                                    .line_height(px(16.5))
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(if selected { c.checked } else { c.fg }),
                            )
                            .when(!catalog.is_some_and(|items| items.contains(value)), |el| {
                                el.child(
                                    text(t(L10nKey::ProvidersManualModel), 10.)
                                        .text_color(c.muted)
                                        .flex_shrink_0(),
                                )
                            })
                            .child(
                                div()
                                    .id(("provider-thinking-model", index))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .size(hit_size(cx))
                                    .my(hit_margin(21., cx))
                                    .rounded(px(4.))
                                    .flex_shrink_0()
                                    .role(gpui::Role::Button)
                                    .aria_label(format!(
                                        "{} {value}",
                                        t(L10nKey::ProvidersThinkingEdit)
                                    ))
                                    .aria_expanded(state.thinking_model.as_ref() == Some(value))
                                    .text_color(c.muted)
                                    .when(!disabled, |el| {
                                        el.focusable()
                                            .cursor_pointer()
                                            .focus_visible(move |style| style.text_color(c.accent))
                                            .hover(move |style| style.bg(c.hover))
                                    })
                                    .child(Icon::empty().path("icons/settings.svg").size(px(15.)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if disabled {
                                            return;
                                        }
                                        this.open_provider_thinking(&thinking_value, window, cx);
                                    })),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !disabled {
                                    this.toggle_settings_provider_model(&toggle_value, window, cx);
                                }
                            }))
                    }),
            )
            .when(candidates.is_empty() && !loading, |el| {
                el.child(
                    div()
                        .text_center()
                        .px(px(10.))
                        .py(px(17.))
                        .child(text(t(empty_key), 12.).text_color(c.muted))
                        .when(
                            catalog.is_none()
                                && query.trim().is_empty()
                                && !state.model_selected_only,
                            |el| {
                                el.child(
                                    super::view::action(
                                        "provider-fetch-models",
                                        t(L10nKey::ProvidersRefresh),
                                        false,
                                        c,
                                        disabled,
                                    )
                                    .mt(px(8.))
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
            })
            .when(can_add, |el| {
                el.child(
                    div()
                        .id("provider-create-model")
                        .min_h(px(30.))
                        .px(px(6.))
                        .py(px(4.))
                        .rounded(px(4.))
                        .text_size(px(11.))
                        .line_height(px(16.5))
                        .text_color(c.accent)
                        .role(gpui::Role::Button)
                        .aria_label(t_fmt(L10nKey::ProvidersAddModel, &[("model", &manual)]))
                        .when(!disabled, |el| {
                            el.focusable()
                                .cursor_pointer()
                                .focus_visible(move |style| style.bg(c.raised))
                                .hover(move |style| style.bg(c.raised))
                        })
                        .child(t_fmt(L10nKey::ProvidersAddModel, &[("model", &manual)]))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if !disabled {
                                this.add_settings_provider_model(&manual, window, cx);
                            }
                        })),
                )
            });
        let panel = div()
            .border_t_1()
            .border_color(c.line)
            .opacity(state.model_motion.sample(Instant::now()).0)
            .child(
                div()
                    .flex()
                    .items_center()
                    .when(
                        !disabled && state.model.focus_handle(cx).is_focused(window),
                        |el| {
                            el.shadow(vec![gpui::BoxShadow {
                                color: c.accent,
                                offset: gpui::point(gpui::px(0.), gpui::px(-2.)),
                                blur_radius: gpui::px(0.),
                                spread_radius: gpui::px(0.),
                                inset: true,
                            }])
                        },
                    )
                    .gap(px(7.))
                    .px(px(9.))
                    .py(px(7.))
                    .child(
                        Icon::empty()
                            .path("icons/search.svg")
                            .size(px(15.))
                            .text_color(c.muted),
                    )
                    .child(
                        div()
                            .id("provider-model-search")
                            .flex_1()
                            .min_w_0()
                            .h(px(24.))
                            .when(cfg!(test), |el| {
                                el.debug_selector(|| "provider-model-search".into())
                            })
                            .child(
                                input(&state.model, true, disabled, c)
                                    .map(|input| gpui::Styled::h(input, px(24.)))
                                    .px_0()
                                    .py_0()
                                    .font_family("Cascadia Code")
                                    .text_size(px(11.))
                                    .line_height(px(16.5)),
                            ),
                    )
                    .child(
                        div()
                            .id("provider-refresh-models")
                            .min_h(gpui::px(24.))
                            .min_w(gpui::px(24.))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .p(px(5.))
                            .rounded(px(4.))
                            .text_size(px(12.))
                            .text_color(c.muted)
                            .role(gpui::Role::Button)
                            .aria_label(t(L10nKey::ProvidersRefresh))
                            .when(!disabled && !loading, |el| {
                                el.focusable()
                                    .cursor_pointer()
                                    .focus_visible(move |style| style.text_color(c.accent))
                                    .hover(move |style| style.bg(c.hover))
                            })
                            .when(disabled || loading, |el| el.opacity(0.5))
                            .child(Icon::empty().path("icons/refresh.svg").size(px(15.)))
                            .child(t(if loading {
                                L10nKey::ProvidersQueryLoading
                            } else {
                                L10nKey::ProvidersRefresh
                            }))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !disabled && !loading {
                                    this.refresh_settings_provider_models(window, cx);
                                }
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(8.))
                    .pb(px(6.))
                    .children(
                        [
                            (false, t(L10nKey::ProvidersAllModels).to_string()),
                            (true, count.clone()),
                        ]
                        .into_iter()
                        .map(|(selected_only, label)| {
                            let selected = state.model_selected_only == selected_only;
                            div()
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
                                .px(px(7.))
                                .py(px(3.))
                                .rounded(px(4.))
                                .text_size(px(11.))
                                .line_height(px(16.))
                                .h(hit_size(cx))
                                .min_w(gpui::px(24.))
                                .my(hit_margin(22., cx))
                                .text_color(if selected { c.fg } else { c.muted })
                                .when(selected, |el| {
                                    el.bg(if c.dark {
                                        c.segment_bg
                                    } else {
                                        gpui::rgb(0xececec).into()
                                    })
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                })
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
                                        .hover(move |style| style.bg(c.hover))
                                })
                                .child(label)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if !disabled {
                                        this.filter_settings_provider_models(
                                            selected_only,
                                            window,
                                            cx,
                                        );
                                    }
                                }))
                        }),
                    )
                    .child(
                        text(cache_status, 10.)
                            .text_color(c.muted)
                            .flex_1()
                            .min_w_0()
                            .text_right(),
                    ),
            )
            .when_some(state.model_status.get(&draft.id), |el, status| {
                let empty =
                    catalog.is_some_and(Vec::is_empty) && status == t(L10nKey::ProvidersQueryEmpty);
                el.child(
                    text(status.clone(), 11.)
                        .px(px(9.))
                        .py(px(7.))
                        .text_color(if empty { c.muted } else { c.danger })
                        .when(!empty, |el| {
                            el.bg(if c.dark {
                                super::view::blend(c.bg, c.danger, 0.08)
                            } else {
                                gpui::rgb(0xfff5f4).into()
                            })
                        }),
                )
            })
            .child(options)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(c.line)
                    .px(px(9.))
                    .py(px(6.))
                    .child(
                        text(t(L10nKey::ProvidersPickerHint), 10.)
                            .text_color(c.muted)
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        div()
                            .id("provider-collapse-models")
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(hit_size(cx))
                            .min_w(gpui::px(24.))
                            .my(hit_margin(14.5, cx))
                            .text_size(px(10.))
                            .text_color(c.accent)
                            .role(gpui::Role::Button)
                            .aria_label(t(L10nKey::ProvidersCollapse))
                            .when(!disabled, |el| {
                                el.focusable()
                                    .cursor_pointer()
                                    .focus_visible(move |style| style.text_color(c.fg))
                            })
                            .child(t(L10nKey::ProvidersCollapse))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !disabled {
                                    this.collapse_settings_provider_models(window, cx);
                                }
                            })),
                    ),
            )
            .when(state.thinking_model.is_some(), |el| {
                el.child(self.provider_thinking(c, cx))
            });
        div()
            .child(
                div()
                    .id("provider-model-picker")
                    .track_focus(&state.model_group)
                    .border_1()
                    .border_color(if c.dark {
                        c.input_edge
                    } else {
                        gpui::rgb(0xd9d9d9).into()
                    })
                    .rounded(px(6.))
                    .bg(c.bg)
                    .overflow_hidden()
                    .child(
                        div()
                            .id("provider-model-trigger")
                            .when(cfg!(test), |el| {
                                el.debug_selector(|| "provider-model-trigger".into())
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .h(px(34.))
                            .px(px(9.))
                            .py(px(7.))
                            .bg(c.input)
                            .role(gpui::Role::Button)
                            .aria_label(t(L10nKey::ProvidersSelectModels))
                            .aria_expanded(state.model_open)
                            .when(!disabled, |el| {
                                el.track_focus(&state.model_trigger)
                                    .cursor_pointer()
                                    .focus_visible(move |style| style.bg(c.selected))
                                    .hover(move |style| {
                                        style.bg(if c.dark {
                                            c.hover
                                        } else {
                                            gpui::rgb(0xeaeaea).into()
                                        })
                                    })
                            })
                            .child(
                                text(model_summary(&draft.models), 11.)
                                    .font_family("Cascadia Code")
                                    .text_ellipsis()
                                    .min_w_0()
                                    .flex_1(),
                            )
                            .child(text(count, 10.).text_color(c.muted).flex_shrink_0())
                            .child(
                                Icon::empty()
                                    .path("icons/chevrons-up-down.svg")
                                    .size(px(15.))
                                    .text_color(c.muted),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !disabled {
                                    this.toggle_settings_provider_picker(window, cx);
                                }
                            })),
                    )
                    .when(state.model_open, |el| el.child(panel)),
            )
            .child(
                text(t(L10nKey::ProvidersModelsHelper), 11.)
                    .line_height(px(16.5))
                    .mt(px(5.))
                    .text_color(c.muted),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn summary_shows_two_ids_and_remaining_count() {
        let models = ["first", "second", "third", "fourth"].map(String::from);
        assert_eq!(super::model_summary(&models[..1]), "first");
        assert_eq!(super::model_summary(&models[..2]), "first, second");
        assert_eq!(
            super::model_summary(&models),
            format!(
                "first, second{}",
                crate::ui::i18n::t_fmt(
                    crate::ui::i18n::L10nKey::ProvidersModelSummaryMore,
                    &[("count", "4")]
                )
            )
        );
        assert_eq!(
            super::model_summary(&[]),
            crate::ui::i18n::t(crate::ui::i18n::L10nKey::ProvidersSelectModels)
        );
    }
}
