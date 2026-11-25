use super::motion::{Segment, SegmentPose};
use super::view::{
    Colors, action, field, focus_ring, hit_margin, hit_size, input, text, ui_px as px,
};
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t, t_fmt};
use crate::ui::settings_style;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, Focusable as _, FontWeight, MouseButton,
    SharedString, Window, div, prelude::*,
};
use gpui_component::Icon;
use gpui_component::input::InputState;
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
                "200000" => "200k".into(),
                "400000" => "400k".into(),
                "1000000" => "1m".into(),
                "16000" => "16k".into(),
                "32000" => "32k".into(),
                "64000" => "64k".into(),
                _ => value,
            }
        })
        .collect()
}

fn capacity_field(
    label: impl Into<SharedString>,
    control: AnyElement,
    small: bool,
    compact: bool,
    c: Colors,
) -> Div {
    if !small {
        return field(label, control, false, compact, c).mb(px(10.));
    }
    div()
        .flex()
        .items_center()
        .gap(px(5.))
        .mb(px(10.))
        .child(
            text(label, 12.)
                .text_color(c.muted)
                .w(px(88.))
                .flex_shrink_0(),
        )
        .child(div().flex_1().min_w_0().child(control))
}

impl Tty7App {
    pub(super) fn provider_detail(
        &self,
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
        let c = Colors::new(cx);
        let disabled = state.store.closing;
        let builtin = draft.source.is_builtin();
        let models = draft.models.clone();
        let api = draft.api;
        // The demo titles the sub-page with the provider's name and puts what
        // the list said about it just underneath.
        let subtitle = format!(
            "{} · {}",
            super::view::API_LABELS
                .get(api)
                .copied()
                .unwrap_or(super::view::API_LABELS[0]),
            t_fmt(
                L10nKey::ProvidersModelCount,
                &[("count", &models.len().to_string())]
            )
        );
        // The sub-page has no header of its own: the page title and the back
        // button come from `settings`, the way they do for a host. What is left
        // here is the state of the draft — unsaved changes, the message, and
        // the two buttons that act on it.
        let feedback = state
            .message
            .clone()
            .unwrap_or_else(|| t(state.feedback_key()).to_string());
        let dirty = state.feedback_key() == L10nKey::ProvidersDirty;
        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .w_full()
            .pb(px(4.))
            .child(
                text(feedback, 11.)
                    .line_height(px(16.5))
                    .text_color(if dirty { c.accent } else { c.muted })
                    .flex_1()
                    .min_w_0(),
            );
        if self.provider_sync_blocked() {
            header = header.child(
                action(
                    "provider-retry-sync",
                    t(L10nKey::ProvidersRetrySync),
                    false,
                    c,
                    disabled,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !disabled {
                        this.retry_settings_provider_sync(cx);
                    }
                })),
            );
        }
        let header = header
            .child(
                action(
                    "provider-cancel",
                    t(L10nKey::ProvidersCancel),
                    false,
                    c,
                    disabled,
                )
                .when(!disabled, |el| {
                    self.provider_hover(
                        el,
                        "provider-cancel",
                        [c.button, c.fg, c.button_edge],
                        [c.raised, c.fg, c.button_edge],
                        cx,
                    )
                })
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "provider-cancel".into())
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !disabled {
                        this.close_settings_provider(true, window, cx);
                    }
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
                .when(!disabled, |el| {
                    self.provider_hover(
                        el,
                        "provider-save",
                        [c.on, c.on_fg, c.on],
                        [c.primary_hover, c.on_fg, c.primary_hover],
                        cx,
                    )
                })
                .when(cfg!(test), |el| {
                    el.debug_selector(|| "provider-save".into())
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !disabled {
                        this.save_settings_provider(window, cx);
                    }
                })),
            );
        let title_icon = div()
            .flex()
            .flex_shrink_0()
            .gap(px(10.))
            .track_focus(&state.icon_group)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(hit_size(cx))
                    .my(hit_margin(20.3, cx))
                    .rounded(px(4.))
                    .text_color(c.muted)
                    .when(draft.icon.is_empty(), |el| {
                        el.child(Icon::empty().path("icons/package.svg").size(px(15.)))
                    })
                    .when(!draft.icon.is_empty(), |el| {
                        el.child(
                            Icon::empty()
                                .path(SharedString::from(format!(
                                    "icons/agents/{}.svg",
                                    draft.icon
                                )))
                                .size(px(15.))
                                .text_color(c.symbol(&draft.icon)),
                        )
                    })
                    .id("provider-detail-icon")
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(t(L10nKey::ProvidersChooseIcon))
                    .aria_expanded(state.icon_open)
                    .when(!disabled && !builtin, |el| {
                        el.track_focus(&state.icon_trigger)
                            .focus_visible(move |style| focus_ring(style, true, c))
                    })
                    .when(state.icon_open, |el| {
                        el.border_color(c.accent).bg(c.icon_hover)
                    })
                    .when(!disabled && !builtin, |el| {
                        self.provider_hover(
                            el,
                            "detail-brand",
                            [
                                if state.icon_open {
                                    c.icon_hover
                                } else {
                                    gpui::transparent_black()
                                },
                                c.icon(&draft.icon),
                                if state.icon_open { c.accent } else { c.edge },
                            ],
                            [c.icon_hover, c.icon(&draft.icon), c.accent],
                            cx,
                        )
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if builtin {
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
            .when(state.icon_open, |el| {
                el.child(super::clipped_overlay::clipped_overlay(
                    self.provider_icons(c, cx),
                ))
            });
        let name = div()
            .w(px(240.))
            .h(px(32.))
            .border_1()
            .border_color(c.input_edge)
            .rounded(px(6.))
            .bg(c.input)
            .overflow_hidden()
            .map(|el| {
                focus_ring(
                    el,
                    !disabled && state.name.focus_handle(cx).is_focused(window),
                    c,
                )
            })
            .child(input(&state.name, false, disabled || builtin, c));
        let api_segment = self.segmented(
            "provider-api",
            &super::view::API_LABELS,
            api,
            cx,
            move |this, index, window, cx| {
                this.select_settings_provider_segment("api", index, window, cx);
            },
        );
        let url = div().w(px(240.)).child(self.provider_input_box(
            &state.url,
            "url",
            false,
            disabled || builtin,
            c,
            window,
            cx,
        ));
        let key = div().w(px(240.)).child(self.provider_input_box(
            &state.key,
            "key",
            true,
            disabled,
            c,
            window,
            cx,
        ));
        let picker = div()
            .w(px(240.))
            .child(self.provider_model_picker(false, disabled, c, window, cx));
        let secondary = action(
            "provider-secondary",
            t(if builtin {
                L10nKey::ProvidersSaveCustom
            } else {
                L10nKey::Delete
            }),
            false,
            c,
            disabled,
        )
        .border_0()
        .bg(gpui::transparent_black())
        .text_size(px(10.))
        .line_height(px(14.5))
        .min_h(hit_size(cx))
        .h(hit_size(cx))
        .my(hit_margin(20.3, cx))
        .px(px(4.))
        .py(px(2.))
        .on_click(cx.listener(move |this, _, window, cx| {
            if disabled {
                return;
            }
            if builtin {
                this.sync_settings_provider_inputs(cx);
                let id = this
                    .active_settings_mut()
                    .and_then(|s| s.providers.as_mut())
                    .and_then(|state| state.store.copy_custom());
                if let Some(id) = id {
                    this.open_settings_provider(&id, window, cx);
                }
            } else {
                let id = this
                    .active_settings()
                    .and_then(|s| s.providers.as_ref())
                    .and_then(|state| state.store.editor.clone());
                if let Some(id) = id {
                    this.change_settings_provider(id, true, window, cx);
                }
            }
        }));

        let connection = settings_style::Page::new(cx)
            .child(self.section_header(t(L10nKey::ProvidersConnection), cx))
            .child(self.settings_row(
                t(L10nKey::ProvidersName),
                "",
                name.into_any_element(),
                cx,
            ))
            .child(self.settings_row(
                "API",
                t(L10nKey::ProvidersApiDesc),
                api_segment,
                cx,
            ))
            .child(self.settings_row(
                t(L10nKey::ProvidersBaseUrl),
                t(L10nKey::ProvidersBaseUrlDesc),
                url.into_any_element(),
                cx,
            ))
            .child(self.settings_row(
                t(L10nKey::ProvidersDefaultModel),
                "",
                picker.into_any_element(),
                cx,
            ));
        let credentials = settings_style::Page::new(cx)
            .child(self.section_header(t(L10nKey::ProvidersCredentials), cx))
            .child(self.settings_row(
                t(L10nKey::ProvidersKey),
                t(L10nKey::SettingsPasswordDesc),
                key.into_any_element(),
                cx,
            ));
        let mut models_page = settings_style::Page::new(cx)
            .child(self.section_header(t(L10nKey::ProvidersModelsGroup), cx));
        if models.is_empty() {
            models_page = models_page.child(self.settings_row(
                t(L10nKey::ProvidersNoModels),
                "",
                div().into_any_element(),
                cx,
            ));
        }
        for (index, model) in models.iter().enumerate() {
            let value = model.clone();
            let remove = action(
                SharedString::from(format!("provider-model-remove-{index}")),
                t(L10nKey::Delete),
                false,
                c,
                disabled,
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if disabled {
                    return;
                }
                this.toggle_settings_provider_model(&value, window, cx);
            }));
            models_page = models_page.child(self.settings_row(
                model.clone(),
                "",
                remove.into_any_element(),
                cx,
            ));
        }
        let add_model = action(
            "provider-model-add",
            t(L10nKey::ProvidersAddModelRow),
            false,
            c,
            disabled,
        )
        .on_click(cx.listener(move |this, _, window, cx| {
            if disabled {
                return;
            }
            if let Some(state) = this
                .active_settings_mut()
                .and_then(|s| s.providers.as_mut())
            {
                state.open_models();
            }
            this.animate_settings_providers(window, cx);
            cx.notify();
        }));
        models_page = models_page.child(self.settings_row("", "", add_model.into_any_element(), cx));
        let mut advanced = settings_style::Page::new(cx)
            .child(self.section_header(t(L10nKey::SettingsAdvanced), cx))
            .child(self.settings_row(
                t(L10nKey::ProvidersChooseIcon),
                "",
                title_icon.into_any_element(),
                cx,
            ));
        for (field, labels, selected) in [
            (
                "context",
                capacity_labels(draft, "context"),
                draft.segment_index("context"),
            ),
            (
                "compression",
                capacity_labels(draft, "compression"),
                draft.segment_index("compression"),
            ),
            (
                "output",
                capacity_labels(draft, "output"),
                draft.segment_index("output"),
            ),
        ] {
            let label = match field {
                "context" => t(L10nKey::ProvidersContextSize),
                "compression" => t(L10nKey::ProvidersCompression),
                _ => t(L10nKey::ProvidersOutput),
            };
            let control = self.segmented(
                SharedString::from(format!("provider-{field}")),
                &labels.iter().map(String::as_str).collect::<Vec<_>>(),
                selected,
                cx,
                move |this, index, window, cx| {
                    this.select_settings_provider_segment(field, index, window, cx);
                },
            );
            advanced = advanced.child(self.settings_row(label, "", control, cx));
        }
        advanced = advanced.child(self.settings_row("", "", secondary.into_any_element(), cx));

        div()
            .flex()
            .flex_col()
            .w_full()
            .child(
                div()
                    .pt(px(5.))
                    .text_size(px(12.))
                    .line_height(px(18.6))
                    .text_color(c.muted)
                    .child(subtitle),
            )
            .child(header)
            .child(connection.done())
            .child(credentials.done())
            .child(models_page.done())
            .child(advanced.done())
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
            .min_w_0()
            .border_1()
            .border_color(c.input_edge)
            .h(px(32.))
            .min_h(gpui::px(26.))
            .flex_shrink_0()
            .rounded(px(6.))
            .bg(c.input)
            .overflow_hidden()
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
                        .cursor_pointer()
                        .role(gpui::Role::Button)
                        .aria_label(t(L10nKey::ProvidersKey))
                        .when(!disabled, |el| {
                            el.focusable()
                                .focus_visible(move |style| style.bg(c.selected))
                        })
                        .when(!disabled, |el| {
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
                    .cursor_pointer()
                    .role(gpui::Role::Button)
                    .aria_label(format!("{} {field}", t(L10nKey::ProvidersCopied)))
                    .when(!disabled, |el| {
                        el.focusable()
                            .focus_visible(move |style| style.bg(c.selected))
                    })
                    .when(!disabled, |el| {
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
        let padding = if small { 7. } else { 9. };
        let widths: Vec<f32> = labels
            .iter()
            .map(|label| {
                (crate::ui::tab_strip::measure_text(
                    window.text_system(),
                    &font,
                    11. * scale,
                    label,
                ) / scale
                    + padding * 2.)
                    .max(if capacity { 54. } else { 0. })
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
                    y += 28.;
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
            .min_h(px(32.))
            .rounded(px(6.))
            .bg(c.segment_bg)
            .child(
                div()
                    .absolute()
                    .left(px(pose.x))
                    .top(px(pose.y))
                    .w(px(pose.width))
                    .h(px(26.))
                    .rounded(px(4.))
                    .bg(c.segment)
                    .shadow(vec![gpui::BoxShadow {
                        color: gpui::rgba(0x20202012).into(),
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
                    .py(px(4.))
                    .rounded(px(4.))
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(if index == selected {
                        c.segment_fg
                    } else {
                        c.muted
                    })
                    .cursor_pointer()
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
            .top(px(28.))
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
                offset: gpui::point(gpui::px(0.), gpui::px(12.)),
                blur_radius: gpui::px(30.),
                spread_radius: gpui::px(0.),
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
                                    .when(!state.store.closing, |el| {
                                        el.track_focus(&state.icon_focus[index]).focus_visible(
                                            move |style| style.border_color(c.accent),
                                        )
                                    })
                                    .when(!state.store.closing, |el| {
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
