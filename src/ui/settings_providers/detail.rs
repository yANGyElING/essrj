use super::motion::{Segment, SegmentPose};
use super::view::{Colors, action, brand, field, focus_ring, hint, input, text};
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable as _, FontWeight, MouseButton,
    SharedString, Window, div, prelude::*, px,
};
use gpui_component::Icon;
use gpui_component::input::InputState;
use std::time::Instant;

impl Tty7App {
    pub(super) fn provider_detail(
        &self,
        small: bool,
        compact: bool,
        list_width: f32,
        c: Colors,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let Some(draft) = state.store.draft().or(state.exit_snapshot.as_ref()) else {
            return div().into_any_element();
        };
        let disabled = state.store.closing;
        let (opacity, offset) = state.detail_motion.sample(Instant::now());
        let name = div()
            .relative()
            .flex()
            .gap(px(10.))
            .track_focus(&state.icon_group)
            .child(
                brand(draft, 39.5, c)
                    .id("provider-detail-icon")
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(t(L10nKey::ProvidersChooseIcon))
                    .aria_expanded(state.icon_open)
                    .when(!disabled, |el| {
                        el.track_focus(&state.icon_trigger)
                            .focus_visible(move |style| style.border_color(c.accent))
                    })
                    .when(state.icon_open, |el| {
                        el.border_color(c.accent).bg(c.icon_hover)
                    })
                    .map(|el| {
                        self.provider_hover(
                            el,
                            "detail-brand",
                            [
                                if state.icon_open {
                                    c.icon_hover
                                } else {
                                    c.tile
                                },
                                c.icon(&draft.icon),
                                if state.icon_open { c.accent } else { c.edge },
                            ],
                            [c.icon_hover, c.icon(&draft.icon), c.accent],
                            cx,
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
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
                                        "", "openai", "claude", "gemini", "deepseek", "qwen",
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
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .border_1()
                    .border_color(c.line)
                    .rounded(px(8.))
                    .bg(c.hover)
                    .overflow_hidden()
                    .map(|el| {
                        focus_ring(
                            el,
                            !disabled && state.name.focus_handle(cx).is_focused(window),
                            c,
                        )
                    })
                    .child(input(&state.name, false, disabled, c)),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if let Some(state) = this
                    .active_settings_mut()
                    .and_then(|s| s.providers.as_mut())
                {
                    state.icon_open = false;
                }
                cx.notify();
            }))
            .when(state.icon_open, |el| {
                el.child(super::clipped_overlay::clipped_overlay(
                    self.provider_icons(c, cx),
                ))
            });
        let content_width = window.viewport_size().width.as_f32()
            - if small {
                136. + 2. + 26.
            } else if compact {
                176. + 2. + list_width + 32. + 1.
            } else {
                220. + 2. + list_width + 56. + 1.
            };
        let control_width = content_width
            - if small {
                0.
            } else if compact {
                68.
            } else {
                102.
            };
        let api = self.provider_segments(
            "api",
            &["Chat Completions", "OpenAi Response", "Anthropic Message"],
            draft.api,
            false,
            disabled,
            control_width,
            c,
            window,
            cx,
        );
        let api_hint = match draft.api {
            1 => L10nKey::ProvidersApiResponsesHint,
            2 => L10nKey::ProvidersApiAnthropicHint,
            _ => L10nKey::ProvidersApiChatHint,
        };
        let models = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when(draft.models.is_empty(), |el| {
                el.child(hint(L10nKey::ProvidersNoModels, c))
            })
            .children(draft.models.iter().enumerate().map(|(index, model)| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(43.))
                    .px(px(10.))
                    .py(px(7.))
                    .border_1()
                    .border_color(c.line)
                    .rounded(px(6.))
                    .bg(c.raised)
                    .child(
                        text(model.clone(), 12.)
                            .font_family("Consolas")
                            .line_height(px(19.2))
                            .flex_1()
                            .min_w_0(),
                    )
                    .child(
                        div()
                            .id(("provider-remove-model", index))
                            .cursor_pointer()
                            .role(gpui::Role::Button)
                            .aria_label(format!("{} {model}", t(L10nKey::ProvidersModels)))
                            .when(!disabled, |el| {
                                el.focusable()
                                    .focus_visible(move |style| style.text_color(c.accent))
                            })
                            .text_color(c.muted)
                            .map(|el| {
                                self.provider_hover(
                                    el,
                                    format!("remove-model-{index}"),
                                    [
                                        gpui::transparent_black(),
                                        c.muted,
                                        gpui::transparent_black(),
                                    ],
                                    [
                                        gpui::transparent_black(),
                                        c.danger,
                                        gpui::transparent_black(),
                                    ],
                                    cx,
                                )
                            })
                            .child(text("×", 17.))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(state) = this
                                    .active_settings_mut()
                                    .and_then(|s| s.providers.as_mut())
                                {
                                    if !state.store.closing {
                                        if let Some(draft) = state.store.draft_mut() {
                                            if index < draft.models.len() {
                                                draft.models.remove(index);
                                            }
                                            state.feedback = Some(L10nKey::ProvidersDirty);
                                        }
                                    }
                                }
                                cx.notify();
                            })),
                    )
            }));
        let model_query = state.model.read(cx).value().to_string();
        let candidates = state.store.candidates(&model_query);
        let dropdown = div()
            .id("provider-model-dropdown")
            .border_t_1()
            .border_color(c.line)
            .p(px(5.))
            .max_h(px(190.))
            .overflow_y_scroll()
            .track_scroll(&state.candidate_scroll)
            .opacity(state.model_motion.sample(Instant::now()).0)
            .relative()
            .left(px(state.model_motion.sample(Instant::now()).1))
            .children(
                candidates
                    .iter()
                    .enumerate()
                    .map(|(index, (value, added))| {
                        let value = value.clone();
                        let added = *added;
                        div()
                            .id(("provider-model-option", index))
                            .px(px(8.))
                            .py(px(8.))
                            .rounded(px(4.))
                            .text_color(if added { c.muted } else { c.fg })
                            .font_family("Consolas")
                            .text_size(px(12.))
                            .line_height(px(18.))
                            .when(!added, |el| {
                                el.cursor_pointer().map(|el| {
                                    self.provider_hover(
                                        el,
                                        format!("candidate-{index}"),
                                        [
                                            if state.model_active == Some(index) {
                                                c.selected
                                            } else {
                                                gpui::transparent_black()
                                            },
                                            c.fg,
                                            gpui::transparent_black(),
                                        ],
                                        [c.selected, c.fg, gpui::transparent_black()],
                                        cx,
                                    )
                                })
                            })
                            .when(state.model_active == Some(index), |el| el.bg(c.selected))
                            .child(if added {
                                format!("{value}  ✓ {}", t(L10nKey::ProvidersAdded))
                            } else {
                                value.clone()
                            })
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !added {
                                    this.add_settings_provider_model(&value, window, cx);
                                }
                            }))
                    }),
            )
            .when(
                candidates.is_empty() && !model_query.trim().is_empty(),
                |el| {
                    let value = model_query.trim().to_string();
                    el.child(
                        div()
                            .id("provider-create-model")
                            .px(px(8.))
                            .py(px(8.))
                            .rounded(px(4.))
                            .font_family("Consolas")
                            .text_size(px(12.))
                            .cursor_pointer()
                            .map(|el| {
                                self.provider_hover(
                                    el,
                                    "create-model",
                                    [gpui::transparent_black(), c.fg, gpui::transparent_black()],
                                    [c.selected, c.fg, gpui::transparent_black()],
                                    cx,
                                )
                            })
                            .child(t_fmt(L10nKey::ProvidersAddModel, &[("model", &value)]))
                            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                                window.prevent_default();
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.add_settings_provider_model(&value, window, cx)
                            })),
                    )
                },
            )
            .when(
                candidates.is_empty() && model_query.trim().is_empty(),
                |el| el.child(hint(L10nKey::ProvidersEmptyCandidates, c)),
            );
        let picker = div()
            .id("provider-model-picker")
            .track_focus(&state.model_group)
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                if let Some(state) = this
                    .active_settings_mut()
                    .and_then(|s| s.providers.as_mut())
                {
                    state.model_open = false;
                }
                cx.notify();
            }))
            .mt(px(10.))
            .border_1()
            .border_color(c.line)
            .rounded(px(8.))
            .bg(c.raised)
            .overflow_hidden()
            .map(|el| {
                focus_ring(
                    el,
                    !disabled && state.model_group.contains_focused(window, cx),
                    c,
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .p(px(4.))
                    .gap(px(5.))
                    .child(
                        input(&state.model, true, disabled, c)
                            .map(|input| gpui::Styled::h(input, px(32.)))
                            .px(px(7.))
                            .py(px(7.))
                            .text_size(px(12.))
                            .line_height(px(18.)),
                    )
                    .child(
                        div()
                            .id("provider-refresh-models")
                            .flex_shrink_0()
                            .px(px(8.))
                            .py(px(5.))
                            .rounded(px(5.))
                            .text_size(px(12.))
                            .text_color(c.muted)
                            .cursor_pointer()
                            .role(gpui::Role::Button)
                            .aria_label(t(L10nKey::ProvidersRefresh))
                            .when(!disabled, |el| {
                                el.focusable()
                                    .focus_visible(move |style| style.text_color(c.accent))
                            })
                            .map(|el| {
                                self.provider_hover(
                                    el,
                                    "refresh-models",
                                    [
                                        gpui::transparent_black(),
                                        c.muted,
                                        gpui::transparent_black(),
                                    ],
                                    [c.hover, c.fg, gpui::transparent_black()],
                                    cx,
                                )
                            })
                            .child(t(L10nKey::ProvidersRefresh))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let Some(state) = this
                                    .active_settings_mut()
                                    .and_then(|s| s.providers.as_mut())
                                else {
                                    return;
                                };
                                if state.store.closing {
                                    return;
                                }
                                if state.store.refresh() {
                                    state.feedback = Some(L10nKey::ProvidersRefreshed);
                                    state.model.update(cx, |input, cx| input.focus(window, cx));
                                    state.open_models();
                                } else {
                                    state.feedback = Some(L10nKey::ProvidersInvalidUrl);
                                    state.url.update(cx, |input, cx| input.focus(window, cx));
                                }
                                this.animate_settings_providers(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .when(state.model_open, |el| el.child(dropdown));
        let detail_fields = div()
            .id("provider-detail-scroll")
            .flex_1()
            .min_h_0()
            .when(!disabled, |el| el.overflow_y_scroll())
            .when(disabled, |el| el.overflow_hidden())
            .track_scroll(&state.detail_scroll)
            .px(px(if small {
                13.
            } else if compact {
                16.
            } else {
                28.
            }))
            .py(px(if small {
                20.
            } else if compact {
                22.
            } else {
                25.
            }))
            .child(field(
                t(L10nKey::ProvidersName),
                name.into_any_element(),
                small,
                compact,
                c,
            ))
            .child(field(
                "API",
                div().child(api).child(hint(api_hint, c)).into_any_element(),
                small,
                compact,
                c,
            ))
            .child(field(
                "Base URL",
                div()
                    .child(
                        self.provider_input_box(&state.url, "url", false, disabled, c, window, cx),
                    )
                    .child(hint(L10nKey::ProvidersUrlHint, c))
                    .into_any_element(),
                small,
                compact,
                c,
            ))
            .child(field(
                t(L10nKey::ProvidersKey),
                div()
                    .child(
                        self.provider_input_box(&state.key, "key", true, disabled, c, window, cx),
                    )
                    .child(hint(L10nKey::ProvidersKeyHint, c))
                    .into_any_element(),
                small,
                compact,
                c,
            ))
            .child(field(
                t(L10nKey::ProvidersModels),
                div()
                    .child(models)
                    .child(picker)
                    .child(hint(L10nKey::ProvidersModelHint, c))
                    .into_any_element(),
                small,
                compact,
                c,
            ))
            .child(field(
                "Context size",
                self.provider_segments(
                    "context",
                    &["200K", "1M"],
                    draft.context,
                    true,
                    disabled,
                    control_width,
                    c,
                    window,
                    cx,
                )
                .into_any_element(),
                small,
                compact,
                c,
            ))
            .child(field(
                t(L10nKey::ProvidersCompression),
                self.provider_segments(
                    "compression",
                    &["200k", "400k", "1m"],
                    draft.compression,
                    true,
                    disabled,
                    control_width,
                    c,
                    window,
                    cx,
                )
                .into_any_element(),
                small,
                compact,
                c,
            ))
            .child(field(
                t(L10nKey::ProvidersOutput),
                div()
                    .child(self.provider_segments(
                        "output",
                        &["16k", "32k", "64k"],
                        draft.output,
                        true,
                        disabled,
                        control_width,
                        c,
                        window,
                        cx,
                    ))
                    .child(hint(L10nKey::ProvidersCapacityHint, c))
                    .into_any_element(),
                small,
                compact,
                c,
            ));
        let footer =
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(if small { 12. } else { 24. }))
                .py(px(if small { 12. } else { 15. }))
                .flex_shrink_0()
                .border_t_1()
                .border_color(c.line)
                .child(
                    text(state.feedback.map(t).unwrap_or(""), 11.)
                        .line_height(px(16.5))
                        .text_color(c.accent)
                        .flex_1()
                        .min_w_0(),
                )
                .child(
                    action(
                        "provider-cancel",
                        t(L10nKey::ProvidersCancel),
                        false,
                        c,
                        disabled,
                    )
                    .map(|el| {
                        self.provider_hover(
                            el,
                            "provider-cancel",
                            [c.raised, c.fg, c.line],
                            [c.hover, c.fg, c.line],
                            cx,
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_settings_provider(true, window, cx)
                    })),
                )
                .child(
                    action(
                        "provider-save",
                        t(L10nKey::ProvidersSave),
                        true,
                        c,
                        disabled,
                    )
                    .map(|el| {
                        self.provider_hover(
                            el,
                            "provider-save",
                            [c.on, c.on_fg, c.on],
                            [c.on, c.on_fg, c.on],
                            cx,
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.sync_settings_provider_inputs(cx);
                        let Some(state) = this
                            .active_settings_mut()
                            .and_then(|s| s.providers.as_mut())
                        else {
                            return;
                        };
                        if state.store.closing {
                            return;
                        }
                        match state.store.save() {
                            Ok(()) => {
                                state.feedback = Some(L10nKey::ProvidersSaved);
                                state.invalid = None;
                            }
                            Err(field) => {
                                state.invalid = Some(field);
                                state.feedback = Some(if field == "name" {
                                    L10nKey::ProvidersInvalidName
                                } else {
                                    L10nKey::ProvidersInvalidUrl
                                });
                                let input = if field == "name" {
                                    &state.name
                                } else {
                                    &state.url
                                };
                                input.update(cx, |input, cx| input.focus(window, cx));
                            }
                        }
                        cx.notify();
                    })),
                );
        div()
            .occlude()
            .flex()
            .flex_col()
            .bg(c.bg)
            .opacity(opacity)
            .min_w_0()
            .when(!small, |el| {
                el.absolute()
                    .top_0()
                    .bottom_0()
                    .right(px(-offset))
                    .left(px(list_width + offset))
                    .border_l_1()
                    .border_color(c.line)
            })
            .when(small, |el| {
                el.relative().left(px(offset)).flex_1().min_h(px(160.))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(move |_, window, cx| {
                if disabled {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            })
            .when(small, |el| el.min_h(px(500.)).flex_shrink_0())
            .child(detail_fields)
            .child(footer)
            .when(disabled, |el| {
                el.child(
                    div()
                        .occlude()
                        .absolute()
                        .inset_0()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_scroll_wheel(|_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        }),
                )
            })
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
    ) -> Div {
        let copy = entity.clone();
        div()
            .flex()
            .items_center()
            .min_w_0()
            .border_1()
            .border_color(c.line)
            .rounded(px(8.))
            .bg(c.hover)
            .overflow_hidden()
            .map(|el| {
                focus_ring(
                    el,
                    !disabled && entity.focus_handle(cx).is_focused(window),
                    c,
                )
            })
            .child(input(entity, true, disabled, c))
            .when(reveal, |el| {
                el.child(
                    div()
                        .id("provider-reveal-key")
                        .p(px(8.))
                        .cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(t(L10nKey::ProvidersKey))
                        .when(!disabled, |el| {
                            el.focusable()
                                .focus_visible(move |style| style.bg(c.selected))
                        })
                        .map(|el| {
                            self.provider_hover(
                                el,
                                "reveal-key",
                                [
                                    gpui::transparent_black(),
                                    c.muted,
                                    gpui::transparent_black(),
                                ],
                                [c.selected, c.muted, gpui::transparent_black()],
                                cx,
                            )
                        })
                        .child(
                            Icon::empty()
                                .path("icons/eye.svg")
                                .size(px(14.))
                                .text_color(c.utility_icon()),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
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
                    .p(px(8.))
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(format!("{} {field}", t(L10nKey::ProvidersCopied)))
                    .when(!disabled, |el| {
                        el.focusable()
                            .focus_visible(move |style| style.bg(c.selected))
                    })
                    .map(|el| {
                        self.provider_hover(
                            el,
                            format!("copy-{field}"),
                            [
                                gpui::transparent_black(),
                                c.muted,
                                gpui::transparent_black(),
                            ],
                            [c.selected, c.muted, gpui::transparent_black()],
                            cx,
                        )
                    })
                    .child(
                        Icon::empty()
                            .path("icons/copy.svg")
                            .size(px(14.))
                            .text_color(c.utility_icon()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if disabled {
                            return;
                        }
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
        labels: &[&'static str],
        selected: usize,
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
        let widths: Vec<f32> = labels
            .iter()
            .map(|label| {
                (crate::ui::tab_strip::measure_text(window.text_system(), &font, 12., label) + 20.)
                    .max(if capacity { 58. } else { 0. })
            })
            .collect();
        let group_width = (widths.iter().sum::<f32>() + 2. * (labels.len() - 1) as f32 + 6.)
            .min(available.max(64.));
        let mut x = 3.;
        let mut y = 3.;
        let poses: Vec<_> = widths
            .iter()
            .map(|width| {
                if x > 3. && x + width > group_width - 3. + 0.1 {
                    x = 3.;
                    y += 32.;
                }
                let pose = SegmentPose {
                    x,
                    y,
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
            .flex_wrap()
            .gap(px(2.))
            .p(px(3.))
            .w(px(group_width))
            .rounded(px(8.))
            .bg(c.hover)
            .child(
                div()
                    .absolute()
                    .left(px(pose.x))
                    .top(px(pose.y))
                    .w(px(pose.width))
                    .h(px(30.))
                    .rounded(px(5.))
                    .bg(c.segment),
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
                    .h(px(30.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(9.))
                    .py(px(5.))
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .rounded(px(5.))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(if index == selected {
                        c.segment_fg
                    } else {
                        c.muted
                    })
                    .cursor_pointer()
                    .role(gpui::Role::RadioButton)
                    .aria_label(*label)
                    .aria_toggled(if index == selected {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .when(!disabled, |el| {
                        el.track_focus(&focus)
                            .tab_index(if index == selected { 0 } else { -1 })
                            .focus_visible(move |el| el.border_color(c.accent))
                    })
                    .child(*label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.select_settings_provider_segment(field, index, window, cx)
                    }))
                    .on_key_down(cx.listener(
                        move |this, event: &gpui::KeyDownEvent, window, cx| {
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
        if let Some(draft) = state.store.draft_mut() {
            match field {
                "api" => draft.api = index,
                "context" => draft.context = index,
                "compression" => draft.compression = index,
                "output" => draft.output = index,
                _ => return,
            }
        }
        state.segment_focus[field][index].focus(window, cx);
        state.feedback = Some(L10nKey::ProvidersDirty);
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
            ("openai", "OpenAI"),
            ("claude", "Claude"),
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
            .top(px(47.5))
            .left(px(state.icon_motion.sample(Instant::now()).1))
            .w(px(300.))
            .max_w_full()
            .p(px(12.))
            .border_1()
            .border_color(c.line)
            .rounded(px(9.))
            .bg(c.raised)
            .shadow(vec![gpui::BoxShadow {
                color: gpui::rgba(0x06090d44).into(),
                offset: gpui::point(px(0.), px(12.)),
                blur_radius: px(30.),
                spread_radius: px(0.),
                inset: false,
            }])
            .opacity(state.icon_motion.sample(Instant::now()).0)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                text(t(L10nKey::ProvidersChooseIcon), 12.)
                    .text_color(c.muted)
                    .mb(px(10.)),
            )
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
                                div()
                                    .id(("provider-icon-choice", index))
                                    .min_w(px(48.))
                                    .w(px(50.))
                                    .flex_grow(1.)
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .gap(px(5.))
                                    .py(px(8.))
                                    .px(px(3.))
                                    .border_1()
                                    .border_color(if selected { c.accent } else { c.edge })
                                    .rounded(px(6.))
                                    .bg(if selected { c.icon_hover } else { c.tile })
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
                                    .track_focus(&state.icon_focus[index])
                                    .focus_visible(move |style| style.border_color(c.accent))
                                    .map(|el| {
                                        self.provider_hover(
                                            el,
                                            format!("icon-option-{index}"),
                                            [
                                                if selected { c.icon_hover } else { c.tile },
                                                c.muted,
                                                if selected { c.accent } else { c.edge },
                                            ],
                                            [c.icon_hover, c.muted, c.accent],
                                            cx,
                                        )
                                    })
                                    .child(
                                        div()
                                            .h(px(23.))
                                            .flex()
                                            .items_center()
                                            .when(icon.is_empty(), |el| {
                                                el.child(
                                                    text(draft.mark.clone(), 11.)
                                                        .font_family("Consolas")
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(c.icon(icon)),
                                                )
                                            })
                                            .when(!icon.is_empty(), |el| {
                                                el.child(
                                                    Icon::empty()
                                                        .path(SharedString::from(format!(
                                                            "icons/agents/{icon}.svg"
                                                        )))
                                                        .size(px(23.))
                                                        .text_color(c.symbol(icon)),
                                                )
                                            }),
                                    )
                                    .child(text(label, 10.).text_color(c.muted))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if let Some(state) = this
                                            .active_settings_mut()
                                            .and_then(|s| s.providers.as_mut())
                                        {
                                            if let Some(draft) = state.store.draft_mut() {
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
