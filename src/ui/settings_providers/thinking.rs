use super::ProviderSettingsState;
use super::model::{Provider, toggle_profile};
use super::view::{Colors, hint, hit_margin, hit_size, input, text, ui_px as px};
use crate::core::agent_provider::{ApiFormat, ThinkingOverride, ThinkingProfile};
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use gpui::{Context, Div, SharedString, Stateful, Window, div, prelude::*};

const PROFILES: &[(ThinkingProfile, &str)] = &[
    (ThinkingProfile::Responses, "Responses"),
    (ThinkingProfile::Chat, "Chat"),
    (ThinkingProfile::OpenRouter, "OpenRouter"),
    (ThinkingProfile::Zai, "Zai"),
    (ThinkingProfile::Qwen, "Qwen"),
    (ThinkingProfile::DeepSeek, "DeepSeek"),
    (ThinkingProfile::AnthropicBudget, "anthropic-budget"),
    (ThinkingProfile::AnthropicAdaptive, "anthropic-adaptive"),
];

const LEVELS: &[(&str, L10nKey)] = &[
    ("off", L10nKey::ProvidersThinkingOff),
    ("minimal", L10nKey::ProvidersThinkingMinimal),
    ("low", L10nKey::ProvidersThinkingLow),
    ("medium", L10nKey::ProvidersThinkingMedium),
    ("high", L10nKey::ProvidersThinkingHigh),
    ("xhigh", L10nKey::ProvidersThinkingXHigh),
    ("max", L10nKey::ProvidersThinkingMax),
];

#[derive(Clone)]
enum Edit {
    Mode(usize),
    Profile(ThinkingProfile),
    Level(&'static str),
}

impl ProviderSettingsState {
    pub(super) fn sync_thinking_inputs(&mut self, cx: &gpui::App) {
        let Some(model) = self.thinking_model.clone() else {
            return;
        };
        let provider = self.thinking_provider.read(cx).value().to_string();
        let template = self.thinking_template.read(cx).value().to_string();
        if let Some(ThinkingOverride::Template {
            provider: id,
            model: name,
            ..
        }) = self
            .store
            .draft_mut()
            .and_then(|draft| draft.thinking_overrides.get_mut(&model))
        {
            *id = provider;
            *name = template;
        }
    }
}

pub(super) fn invalid_thinking(draft: &Provider, model: &str) -> bool {
    draft
        .thinking_overrides
        .get(model)
        .is_some_and(|value| !value.valid_for(ApiFormat::ALL[draft.api]))
}

impl Tty7App {
    #[cfg(test)]
    pub(super) fn open_provider_thinking(
        &mut self,
        model: &str,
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
        state.sync_thinking_inputs(cx);
        if state.thinking_model.as_deref() == Some(model) {
            state.thinking_model = None;
        } else {
            if !state.store.candidates("").iter().any(|(id, _)| id == model) {
                return;
            }
            let Some(draft) = state.store.draft() else {
                return;
            };
            let (provider, template) = match draft.thinking_overrides.get(model) {
                Some(ThinkingOverride::Template {
                    provider, model, ..
                }) => (provider.clone(), model.clone()),
                _ => (String::new(), String::new()),
            };
            state.thinking_model = Some(model.into());
            for (input, value) in [
                (&state.thinking_provider, provider),
                (&state.thinking_template, template),
            ] {
                input.update(cx, |input, cx| input.set_value(value, window, cx));
            }
        }
        cx.notify();
    }

    fn edit_provider_thinking(&mut self, edit: Edit, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        if state.store.closing {
            return;
        }
        state.sync_thinking_inputs(cx);
        let Some(model) = state.thinking_model.clone() else {
            return;
        };
        let Some(draft) = state.store.draft_mut() else {
            return;
        };
        match edit {
            Edit::Mode(mode) => draft.select_thinking_mode(&model, mode),
            Edit::Profile(profile) => {
                if profile.api() != ApiFormat::ALL[draft.api] {
                    return;
                }
                draft.select_thinking_profile(&model, profile);
            }
            Edit::Level(level) => draft.toggle_thinking_level(&model, level),
        }
        // InputStates must follow the new draft when switching into Template.
        let (provider, template) = match draft.thinking_overrides.get(&model) {
            Some(ThinkingOverride::Template {
                provider, model, ..
            }) => (provider.clone(), model.clone()),
            _ => (String::new(), String::new()),
        };
        for (input, value) in [
            (&state.thinking_provider, provider),
            (&state.thinking_template, template),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        state.feedback = Some(L10nKey::ProvidersDirty);
        state.message = None;
        cx.notify();
    }

    fn thinking_choice(
        &self,
        id: String,
        label: &str,
        selected: bool,
        locked: bool,
        edit: Edit,
        c: Colors,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let disabled = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .is_none_or(|state| state.store.closing)
            || locked;
        let selector = id.clone();
        div()
            .id(SharedString::from(id))
            .flex()
            .items_center()
            .justify_center()
            .px(px(6.))
            .py(px(3.))
            .min_h(hit_size(cx))
            .min_w(gpui::px(24.))
            .rounded(px(4.))
            .border_1()
            .border_color(gpui::transparent_black())
            .bg(if selected { c.segment } else { c.hover })
            .text_color(if selected { c.segment_fg } else { c.muted })
            .text_size(px(10.))
            .line_height(px(15.))
            .role(gpui::Role::RadioButton)
            .aria_label(label.to_string())
            .when(!disabled, |el| {
                el.focusable()
                    .cursor_pointer()
                    .focus_visible(move |style| style.border_color(c.accent))
            })
            .child(label.to_string())
            .when(cfg!(test), |el| {
                el.debug_selector(move || selector.clone().into())
            })
            .when(disabled, |el| el.opacity(0.5).cursor_default())
            .aria_toggled(if selected {
                gpui::Toggled::True
            } else {
                gpui::Toggled::False
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if !disabled {
                    this.edit_provider_thinking(edit.clone(), window, cx);
                }
            }))
    }

    pub(super) fn provider_thinking(&self, c: Colors, cx: &mut Context<Self>) -> Div {
        let state = self
            .active_settings()
            .and_then(|s| s.providers.as_ref())
            .unwrap();
        let Some(model) = state.thinking_model.as_ref() else {
            return div();
        };
        let Some(draft) = state.store.draft() else {
            return div();
        };
        let disabled = state.store.closing;
        let mode = draft.thinking_mode(model);
        let mut editor = div()
            .p(px(10.))
            .border_t_1()
            .border_color(c.line)
            .bg(c.raised)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        text(
                            format!("{} / {model}", t(L10nKey::ProvidersThinkingEdit)),
                            11.,
                        )
                        .font_family("Cascadia Code")
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(
                        div()
                            .id("provider-thinking-collapse")
                            .flex()
                            .items_center()
                            .justify_center()
                            .h(hit_size(cx))
                            .min_w(gpui::px(24.))
                            .my(hit_margin(18.5, cx))
                            .role(gpui::Role::Button)
                            .aria_label(t(L10nKey::ProvidersCollapse))
                            .text_size(px(11.))
                            .text_color(c.accent)
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .when(!disabled, |el| {
                                el.focusable()
                                    .cursor_pointer()
                                    .focus_visible(move |style| style.border_color(c.accent))
                            })
                            .child(t(L10nKey::ProvidersCollapse))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(state) = this
                                    .active_settings_mut()
                                    .and_then(|s| s.providers.as_mut())
                                {
                                    if state.store.closing {
                                        return;
                                    }
                                    state.sync_thinking_inputs(cx);
                                    state.thinking_model = None;
                                    state.model.update(cx, |input, cx| input.focus(window, cx));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div().flex().flex_wrap().gap(px(5.)).mt(px(7.)).children(
                    [
                        L10nKey::ProvidersThinkingAuto,
                        L10nKey::ProvidersThinkingDisabled,
                        L10nKey::ProvidersThinkingTemplate,
                        L10nKey::ProvidersThinkingCustom,
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, key)| {
                        self.thinking_choice(
                            format!("provider-thinking-mode-{index}"),
                            t(key),
                            mode == index,
                            false,
                            Edit::Mode(index),
                            c,
                            cx,
                        )
                    }),
                ),
            );
        if let Some(ThinkingOverride::Template { api, .. }) = draft.thinking_overrides.get(model) {
            editor = editor.child(
                div()
                    .mt(px(8.))
                    .child(text(t(L10nKey::ProvidersThinkingProvider), 11.).text_color(c.muted))
                    .child(
                        div()
                            .border_1()
                            .border_color(c.line)
                            .rounded(px(4.))
                            .bg(c.bg)
                            .child(input(&state.thinking_provider, true, disabled, c)),
                    )
                    .child(text(t(L10nKey::ProvidersThinkingModel), 11.).text_color(c.muted))
                    .child(
                        div()
                            .border_1()
                            .border_color(c.line)
                            .rounded(px(4.))
                            .bg(c.bg)
                            .child(input(&state.thinking_template, true, disabled, c)),
                    )
                    .child(text(api.label(), 11.).text_color(c.muted)),
            );
        }
        if let Some(ThinkingOverride::Custom { profile, levels }) =
            draft.thinking_overrides.get(model)
        {
            editor = editor
                .child(
                    text(t(L10nKey::ProvidersThinkingProfile), 11.)
                        .mt(px(8.))
                        .text_color(c.muted),
                )
                .child(div().flex().flex_wrap().gap(px(5.)).children(
                    PROFILES.iter().enumerate().map(|(index, (choice, label))| {
                        self.thinking_choice(
                            format!("provider-thinking-profile-{index}"),
                            label,
                            profile == choice,
                            choice.api() != ApiFormat::ALL[draft.api],
                            Edit::Profile(*choice),
                            c,
                            cx,
                        )
                    }),
                ))
                .child(
                    text(t(L10nKey::ProvidersThinkingLevels), 11.)
                        .mt(px(8.))
                        .text_color(c.muted),
                )
                .child(
                    div().flex().flex_wrap().gap(px(5.)).children(
                        LEVELS
                            .iter()
                            .filter(|(level, _)| {
                                !toggle_profile(profile) || matches!(*level, "off" | "high")
                            })
                            .map(|(level, key)| {
                                self.thinking_choice(
                                    format!("provider-thinking-level-{level}"),
                                    t(*key),
                                    levels.iter().any(|value| value == level),
                                    toggle_profile(profile) || *level == "off",
                                    Edit::Level(level),
                                    c,
                                    cx,
                                )
                            }),
                    ),
                );
            if toggle_profile(profile) {
                editor = editor.child(hint(L10nKey::ProvidersThinkingToggleHint, c));
            }
        }
        if invalid_thinking(draft, model) {
            editor = editor.child(hint(L10nKey::ProvidersThinkingInvalid, c).text_color(c.danger));
        }
        editor.child(hint(L10nKey::ProvidersThinkingHint, c))
    }
}
