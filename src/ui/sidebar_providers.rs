use gpui::{
    AnyElement, Context, Entity, FontWeight, MouseButton, Subscription, Window, div, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use tty7_core::core::agent_provider::{
    AgentProvider, ApiFormat, ProviderDraft, ProviderFormError, parse_models,
};
use uuid::Uuid;

use crate::core::config::Config;
use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};

pub(crate) struct ProviderEditor {
    pub(crate) id: Option<Uuid>,
    name: Entity<InputState>,
    base_url: Entity<InputState>,
    api_key: Entity<InputState>,
    models: Entity<InputState>,
    format: ApiFormat,
    context: String,
    visible_models: Option<Vec<String>>,
    error: Option<String>,
    delete_armed: bool,
    scroll: gpui::ScrollHandle,
    _subs: Vec<Subscription>,
}

impl Tty7App {
    pub(crate) fn open_sidebar_provider_editor(
        &mut self,
        selected: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_model_menu(cx);
        self.close_think_menu(cx);
        self.close_ws_menu(cx);
        let saved = cx.global::<Config>().agent_providers.clone();
        let current = selected
            .and_then(|id| saved.iter().find(|provider| provider.id == id))
            .or_else(|| saved.first());
        self.load_sidebar_provider_editor(current, window, cx);
    }

    fn load_sidebar_provider_editor(
        &mut self,
        provider: Option<&AgentProvider>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let draft = provider
            .map(ProviderDraft::of)
            .unwrap_or_else(|| ProviderDraft {
                icon: "pi".into(),
                context: "200k".into(),
                ..Default::default()
            });
        let name = cx.new(|cx| InputState::new(window, cx).default_value(draft.name));
        let base_url = cx.new(|cx| InputState::new(window, cx).default_value(draft.base_url));
        let api_key = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .default_value(draft.api_key)
        });
        let models = cx.new(|cx| {
            InputState::new(window, cx)
                .multi_line(true)
                .default_value(draft.models)
        });
        let subs = vec![cx.subscribe_in(
            &models,
            window,
            |_this, _input, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        )];
        self.sidebar_provider_editor = Some(ProviderEditor {
            id: draft.id,
            name,
            base_url,
            api_key,
            models,
            format: draft.format,
            context: draft.context,
            visible_models: draft.visible_models,
            error: None,
            delete_armed: false,
            scroll: gpui::ScrollHandle::new(),
            _subs: subs,
        });
        cx.notify();
    }

    fn save_sidebar_provider(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.sidebar_provider_editor.as_ref() else {
            return;
        };
        let previous = editor.id.and_then(|id| {
            cx.global::<Config>()
                .agent_providers
                .iter()
                .find(|provider| provider.id == id)
                .cloned()
        });
        let mut draft = previous
            .as_ref()
            .map(ProviderDraft::of)
            .unwrap_or_else(|| ProviderDraft {
                icon: "pi".into(),
                ..Default::default()
            });
        // Built-in metadata is shipped by the application; only credentials
        // and the visible-model selection are editable here.
        if previous
            .as_ref()
            .is_none_or(|provider| !provider.is_builtin())
        {
            draft.name = editor.name.read(cx).value().to_string();
            draft.base_url = editor.base_url.read(cx).value().to_string();
            draft.models = editor.models.read(cx).value().to_string();
            draft.format = editor.format;
            draft.context = editor.context.clone();
        }
        draft.api_key = editor.api_key.read(cx).value().to_string();
        draft.visible_models = editor.visible_models.clone();
        let candidate = match draft.validate() {
            Ok(record) => record,
            Err(reason) => {
                let message = match reason {
                    ProviderFormError::NameRequired => t(L10nKey::SettingsNameHint),
                    ProviderFormError::BaseUrlNotHttp => t(L10nKey::SidebarProviderInvalidUrl),
                };
                if let Some(editor) = self.sidebar_provider_editor.as_mut() {
                    editor.error = Some(message.to_string());
                }
                cx.notify();
                return;
            }
        };
        let config = cx.global_mut::<Config>();
        let before = config.clone();
        if let Some(index) = config
            .agent_providers
            .iter()
            .position(|provider| provider.id == candidate.id)
        {
            config.agent_providers[index] = candidate.clone();
        } else {
            config.agent_providers.push(candidate.clone());
        }
        if let Err(error) = config.try_save() {
            *config = before;
            if let Some(editor) = self.sidebar_provider_editor.as_mut() {
                editor.error = Some(error.to_string());
            }
            cx.notify();
            return;
        }
        tty7_core::core::pi_models::sync_pi_catalog();
        self.sidebar_provider_editor = None;
        cx.notify();
    }

    fn delete_sidebar_provider(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self
            .sidebar_provider_editor
            .as_ref()
            .and_then(|editor| editor.id)
        else {
            return;
        };
        let config = cx.global_mut::<Config>();
        let Some(index) = config
            .agent_providers
            .iter()
            .position(|provider| provider.id == id && !provider.is_builtin())
        else {
            return;
        };
        let before = config.clone();
        config.agent_providers.remove(index);
        if config.agent_provider == Some(id) {
            config.agent_provider = None;
            config.agent_model = None;
        }
        if let Err(error) = config.try_save() {
            *config = before;
            if let Some(editor) = self.sidebar_provider_editor.as_mut() {
                editor.error = Some(error.to_string());
                editor.delete_armed = false;
            }
        } else {
            tty7_core::core::pi_models::sync_pi_catalog();
            self.sidebar_provider_editor = None;
        }
        cx.notify();
    }

    pub(crate) fn render_sidebar_provider_editor(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.sidebar_open(cx) {
            return None;
        }
        let editor = self.sidebar_provider_editor.as_ref()?;
        let anchor = self.model_trigger_bounds.get()?;
        let providers = cx.global::<Config>().agent_providers.clone();
        let selected = editor.id;
        let builtin = selected
            .and_then(|id| providers.iter().find(|provider| provider.id == id))
            .is_some_and(AgentProvider::is_builtin);
        let border = cx.theme().border;
        let hover = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().sidebar.hover);
        let raised = gpui::rgb(cx.global::<crate::ui::presets::Surfaces>().popover.base);
        let text = cx.theme().sidebar_foreground;
        let muted = cx.theme().muted_foreground;
        let width = (window.viewport_size().width.as_f32() - 24.)
            .min(340.)
            .max(220.);
        let height = window.viewport_size().height.as_f32();
        let bottom = (height - anchor.origin.y.as_f32() + 4.).max(4.);
        let left = anchor
            .origin
            .x
            .as_f32()
            .min((window.viewport_size().width.as_f32() - width - 12.).max(12.));
        let field = |label: &'static str, input: &Entity<InputState>| {
            v_flex()
                .gap(px(4.))
                .child(div().text_xs().text_color(muted).child(label))
                .child(
                    div()
                        .border_1()
                        .border_color(border)
                        .rounded(px(5.))
                        .px(px(7.))
                        .py(px(3.))
                        .child(Input::new(input).appearance(false)),
                )
        };
        let mut form = v_flex()
            .id("sidebar-provider-editor-scroll")
            .track_scroll(&editor.scroll)
            .overflow_y_scroll()
            .min_h_0()
            .max_h(px((height * 0.72 - 60.).max(80.)))
            .gap(px(10.))
            .px(px(12.))
            .py(px(10.));
        for (index, provider) in providers.iter().enumerate() {
            let id = provider.id;
            form = form.child(
                h_flex()
                    .id(("sidebar-provider-choice", index))
                    .min_h(px(26.))
                    .px(px(7.))
                    .rounded(px(5.))
                    .items_center()
                    .cursor_pointer()
                    .text_sm()
                    .text_color(text)
                    .when(selected == Some(id), |row| row.bg(hover))
                    .child(div().truncate().child(provider.name.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let record = cx
                            .global::<Config>()
                            .agent_providers
                            .iter()
                            .find(|p| p.id == id)
                            .cloned();
                        this.load_sidebar_provider_editor(record.as_ref(), window, cx);
                    })),
            );
        }
        form = form.child(
            h_flex()
                .id("sidebar-provider-new")
                .cursor_pointer()
                .text_sm()
                .text_color(text)
                .py(px(5.))
                .child(t(L10nKey::SidebarProviderNew))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.load_sidebar_provider_editor(None, window, cx)
                })),
        );
        if !builtin {
            form = form.child(field(t(L10nKey::SettingsName), &editor.name));
            form = form.child(field(t(L10nKey::SidebarProviderUrl), &editor.base_url));
        }
        form = form.child(field(t(L10nKey::SidebarProviderKey), &editor.api_key));
        if !builtin {
            form = form.child(field(t(L10nKey::SidebarProviderModels), &editor.models));
            form = form.child(h_flex().gap(px(4.)).children(
                ApiFormat::ALL.iter().enumerate().map(|(i, format)| {
                    let format = *format;
                    div()
                        .id(("sidebar-provider-format", i))
                        .flex_1()
                        .min_w_0()
                        .px(px(3.))
                        .py(px(5.))
                        .rounded(px(4.))
                        .text_xs()
                        .cursor_pointer()
                        .bg(if editor.format == format {
                            hover
                        } else {
                            raised
                        })
                        .child(match format {
                            ApiFormat::OpenAiChat => "Chat",
                            ApiFormat::OpenAiResponses => "Responses",
                            ApiFormat::AnthropicMessages => "Anthropic",
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(editor) = this.sidebar_provider_editor.as_mut() {
                                editor.format = format;
                                cx.notify();
                            }
                        }))
                }),
            ));
        }
        if !builtin {
            form = form.child(
                h_flex()
                    .gap(px(4.))
                    .children(
                        ["200k", "1m"]
                            .into_iter()
                            .enumerate()
                            .map(|(index, value)| {
                                div()
                                    .id(("sidebar-provider-context", index))
                                    .flex_1()
                                    .px(px(8.))
                                    .py(px(5.))
                                    .rounded(px(4.))
                                    .text_xs()
                                    .cursor_pointer()
                                    .bg(if editor.context == value {
                                        hover
                                    } else {
                                        raised
                                    })
                                    .child(value)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(editor) = this.sidebar_provider_editor.as_mut()
                                        {
                                            editor.context = value.to_string();
                                            cx.notify();
                                        }
                                    }))
                            }),
                    ),
            );
        }
        let models = if builtin {
            providers
                .iter()
                .find(|provider| Some(provider.id) == selected)
                .map(|provider| provider.models.clone())
                .unwrap_or_default()
        } else {
            parse_models(&editor.models.read(cx).value())
        };
        for (index, model) in models.into_iter().enumerate() {
            let checked = editor
                .visible_models
                .as_ref()
                .map_or(true, |list| list.contains(&model));
            let name = model.clone();
            form = form.child(
                h_flex()
                    .id(("sidebar-provider-model", index))
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .text_xs()
                    .child(
                        div()
                            .flex_shrink_0()
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(3.))
                            .border_1()
                            .border_color(border)
                            .when(checked, |cell| cell.bg(hover))
                            .when(checked, |cell| {
                                cell.child(Icon::new(IconName::Check).size(px(12.)))
                            }),
                    )
                    .child(div().min_w_0().truncate().child(model))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let Some(editor) = this.sidebar_provider_editor.as_mut() else {
                            return;
                        };
                        let all = if editor
                            .id
                            .and_then(|id| {
                                cx.global::<Config>()
                                    .agent_providers
                                    .iter()
                                    .find(|provider| provider.id == id)
                                    .filter(|provider| provider.is_builtin())
                            })
                            .is_some()
                        {
                            cx.global::<Config>()
                                .agent_providers
                                .iter()
                                .find(|provider| Some(provider.id) == editor.id)
                                .map(|provider| provider.models.clone())
                                .unwrap_or_default()
                        } else {
                            parse_models(&editor.models.read(cx).value())
                        };
                        let list = editor.visible_models.get_or_insert(all);
                        if let Some(at) = list.iter().position(|item| *item == name) {
                            list.remove(at);
                        } else {
                            list.push(name.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        if let Some(error) = &editor.error {
            form = form.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(error.clone()),
            );
        }
        let footer = h_flex()
            .items_center()
            .justify_between()
            .px(px(12.))
            .py(px(7.))
            .border_t_1()
            .border_color(border)
            .when(
                selected.is_some() && !builtin && !editor.delete_armed,
                |row| {
                    row.child(
                        Button::new("sidebar-provider-delete")
                            .icon(IconName::Delete)
                            .ghost()
                            .small()
                            .tooltip(t(L10nKey::Delete))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(editor) = this.sidebar_provider_editor.as_mut() {
                                    editor.delete_armed = true;
                                    cx.notify();
                                }
                            })),
                    )
                },
            )
            .when(editor.delete_armed, |row| {
                row.child(
                    Button::new("sidebar-provider-delete-cancel")
                        .label(t(L10nKey::Cancel))
                        .small()
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(editor) = this.sidebar_provider_editor.as_mut() {
                                editor.delete_armed = false;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    Button::new("sidebar-provider-delete-confirm")
                        .label(t(L10nKey::Delete))
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| this.delete_sidebar_provider(cx))),
                )
            })
            .child(div().flex_1())
            .when(!editor.delete_armed, |row| {
                row.child(
                    Button::new("sidebar-provider-save")
                        .label(t(L10nKey::Save))
                        .small()
                        .on_click(cx.listener(|this, _, _, cx| this.save_sidebar_provider(cx))),
                )
            });
        let card = v_flex()
            .w(px(width))
            .bg(raised)
            .border_1()
            .border_color(border)
            .rounded(px(6.))
            .shadow_lg()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .px(px(12.))
                    .py(px(8.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_sm()
                            .child(t(L10nKey::SidebarManageModels)),
                    )
                    .child(
                        Button::new("sidebar-provider-close")
                            .icon(IconName::Close)
                            .ghost()
                            .small()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sidebar_provider_editor = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(form)
            .child(footer);
        Some(
            div()
                .absolute()
                .inset_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.sidebar_provider_editor = None;
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .occlude()
                        .absolute()
                        .left(px(left))
                        .bottom(px(bottom))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(card),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn builtin_key_save_enables_the_picker(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            tty7_core::core::agent_provider::seed_builtins(
                &mut cx.global_mut::<Config>().agent_providers,
            );
            app.open_sidebar_provider_editor(None, window, cx);
            let editor = app.sidebar_provider_editor.as_ref().expect("editor opened");
            let id = editor.id.expect("first built-in selected");
            editor.api_key.update(cx, |input, cx| {
                input.set_value("test-key", window, cx);
            });
            app.save_sidebar_provider(cx);
            assert!(app.sidebar_provider_editor.is_none());
            let provider = cx
                .global::<Config>()
                .agent_providers
                .iter()
                .find(|p| p.id == id)
                .unwrap();
            assert_eq!(provider.api_key, "test-key");
            assert!(provider.is_builtin());
            assert!(!app.provider_rows(cx).is_empty());
        });
        vcx.run_until_parked();
    }

    #[gpui::test]
    fn custom_provider_validation_and_delete_confirmation(cx: &mut TestAppContext) {
        let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
        app.update_in(&mut vcx, |app, window, cx| {
            app.load_sidebar_provider_editor(None, window, cx);
            let editor = app.sidebar_provider_editor.as_ref().unwrap();
            let name = editor.name.clone();
            let base_url = editor.base_url.clone();
            let key = editor.api_key.clone();
            let models = editor.models.clone();
            name.update(cx, |input, cx| input.set_value("Relay", window, cx));
            base_url.update(cx, |input, cx| input.set_value("invalid", window, cx));
            key.update(cx, |input, cx| input.set_value("test-key", window, cx));
            models.update(cx, |input, cx| input.set_value("model-one", window, cx));
            app.save_sidebar_provider(cx);
            assert!(
                app.sidebar_provider_editor
                    .as_ref()
                    .unwrap()
                    .error
                    .is_some()
            );
            assert!(cx.global::<Config>().agent_providers.is_empty());

            base_url.update(cx, |input, cx| {
                input.set_value("https://relay.example/v1", window, cx)
            });
            app.save_sidebar_provider(cx);
            let provider = cx
                .global::<Config>()
                .agent_providers
                .first()
                .unwrap()
                .clone();
            assert!(app.sidebar_provider_editor.is_none());
            assert_eq!(provider.models, ["model-one"]);
            assert_eq!(app.provider_rows(cx)[0].id, provider.id);

            app.open_sidebar_provider_editor(Some(provider.id), window, cx);
            app.sidebar_provider_editor.as_mut().unwrap().delete_armed = true;
            app.delete_sidebar_provider(cx);
            assert!(cx.global::<Config>().agent_providers.is_empty());
            assert!(app.sidebar_provider_editor.is_none());
        });
        vcx.run_until_parked();
    }
}
