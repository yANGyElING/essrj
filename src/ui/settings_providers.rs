//! Isolated, window-lifetime demonstration data. No Config or network access.
mod clipped_overlay;
#[cfg(test)]
mod clipped_overlay_tests;
mod detail;
mod model;
mod motion;
#[cfg(test)]
mod tests;
mod view;

use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use gpui::{Context, Entity, EntityInputHandler as _, Subscription, Window, prelude::*, px};
use gpui_component::input::{InputEvent, InputState};
use model::Store;
use motion::Surface;
use std::time::Instant;
use std::{cell::RefCell, collections::HashMap};

pub(crate) struct ProviderSettingsState {
    store: Store,
    exit_snapshot: Option<model::Provider>,
    search: Entity<InputState>,
    name: Entity<InputState>,
    url: Entity<InputState>,
    key: Entity<InputState>,
    model: Entity<InputState>,
    list_scroll: gpui::ScrollHandle,
    detail_scroll: gpui::ScrollHandle,
    candidate_scroll: gpui::ScrollHandle,
    detail_motion: Surface,
    icon_motion: Surface,
    model_motion: Surface,
    icon_open: bool,
    model_open: bool,
    model_active: Option<usize>,
    icon_trigger: gpui::FocusHandle,
    icon_focus: Vec<gpui::FocusHandle>,
    icon_group: gpui::FocusHandle,
    model_group: gpui::FocusHandle,
    hover_motion: RefCell<HashMap<String, motion::Toggle>>,
    switch_motion: RefCell<HashMap<String, motion::Toggle>>,
    segments: RefCell<HashMap<&'static str, motion::Segment>>,
    segment_focus: HashMap<&'static str, Vec<gpui::FocusHandle>>,
    revealed: bool,
    feedback: Option<L10nKey>,
    invalid: Option<&'static str>,
    _subscriptions: Vec<Subscription>,
}

impl ProviderSettingsState {
    pub fn new(window: &mut Window, cx: &mut Context<Tty7App>) -> Self {
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::ProvidersSearch)));
        let name = cx.new(|cx| InputState::new(window, cx));
        let url = cx.new(|cx| InputState::new(window, cx));
        let key = cx.new(|cx| InputState::new(window, cx).masked(true));
        let model =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::ProvidersModelSearch)));
        let icon_trigger = cx.focus_handle().tab_index(0);
        let icon_group = cx.focus_handle();
        let model_group = cx.focus_handle();
        let mut subscriptions = vec![
            cx.on_focus_out(&icon_group, window, |this: &mut Tty7App, _, _, cx| {
                if let Some(state) = this
                    .active_settings_mut()
                    .and_then(|s| s.providers.as_mut())
                {
                    state.icon_open = false;
                }
                cx.notify();
            }),
            cx.on_focus_out(&model_group, window, |this: &mut Tty7App, _, _, cx| {
                if let Some(state) = this
                    .active_settings_mut()
                    .and_then(|s| s.providers.as_mut())
                {
                    state.model_open = false;
                }
                cx.notify();
            }),
        ];
        for (field, input) in [
            ("search", &search),
            ("name", &name),
            ("url", &url),
            ("key", &key),
            ("model", &model),
        ] {
            subscriptions.push(cx.subscribe_in(
                input,
                window,
                move |this, input, event, window, cx| {
                    if field == "model" && matches!(event, InputEvent::PressEnter { .. }) {
                        let composing = input.update(cx, |input, cx| {
                            input.marked_text_range(window, cx).is_some()
                        });
                        if !composing {
                            this.submit_settings_provider_model(window, cx);
                        }
                        return;
                    }
                    let Some(state) = this
                        .active_settings_mut()
                        .and_then(|s| s.providers.as_mut())
                    else {
                        return;
                    };
                    if matches!(event, InputEvent::Focus) && field == "model" {
                        state.open_models();
                    }
                    if !matches!(event, InputEvent::Change) {
                        cx.notify();
                        return;
                    }
                    let value = input.read(cx).value().to_string();
                    if field == "model" {
                        state.open_models();
                    } else if field != "search" && !state.store.closing {
                        if let Some(draft) = state.store.draft_mut() {
                            match field {
                                "name" => draft.name = value,
                                "url" => draft.url = value,
                                "key" => draft.key = value,
                                _ => {}
                            }
                            state.feedback = Some(L10nKey::ProvidersDirty);
                            state.invalid = None;
                        }
                    }
                    cx.notify();
                },
            ));
        }
        Self {
            store: Store::new(),
            exit_snapshot: None,
            search,
            name,
            url,
            key,
            model,
            list_scroll: gpui::ScrollHandle::new(),
            detail_scroll: gpui::ScrollHandle::new(),
            candidate_scroll: gpui::ScrollHandle::new(),
            detail_motion: Surface::hidden(),
            icon_motion: Surface::hidden(),
            model_motion: Surface::hidden(),
            icon_open: false,
            model_open: false,
            model_active: None,
            icon_trigger,
            icon_focus: (0..10).map(|_| cx.focus_handle().tab_index(0)).collect(),
            icon_group,
            model_group,
            hover_motion: RefCell::new(HashMap::new()),
            switch_motion: RefCell::new(HashMap::new()),
            segments: RefCell::new(HashMap::new()),
            segment_focus: [
                ("api", 3),
                ("context", 2),
                ("compression", 3),
                ("output", 3),
            ]
            .into_iter()
            .map(|(field, count)| {
                (
                    field,
                    (0..count).map(|_| cx.focus_handle().tab_index(0)).collect(),
                )
            })
            .collect(),
            revealed: false,
            feedback: None,
            invalid: None,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn hide_for_navigation(&mut self) {
        self.store.hide();
        self.exit_snapshot = None;
        self.icon_open = false;
        self.model_open = false;
        self.detail_motion.reset();
        self.icon_motion.reset();
        self.model_motion.reset();
    }

    fn open_models(&mut self) {
        if self.store.closing {
            return;
        }
        if !self.model_open {
            self.model_motion.enter_popover(
                !crate::ui::tab_strip::badge_motion_enabled(),
                Instant::now(),
            );
        }
        self.model_open = true;
        self.model_active = None;
    }
}

impl Tty7App {
    pub(crate) fn sync_settings_provider_inputs(&mut self, cx: &mut Context<Self>) {
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        if state.store.closing {
            return;
        }
        let name = state.name.read(cx).value().to_string();
        let url = state.url.read(cx).value().to_string();
        let key = state.key.read(cx).value().to_string();
        if let Some(draft) = state.store.draft_mut() {
            draft.name = name;
            draft.url = url;
            draft.key = key;
        }
    }

    fn open_settings_provider(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_settings_provider_inputs(cx);
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        let switching = state.store.editor.is_some();
        if !state.store.open(id) {
            return;
        }
        let draft = state.store.draft().unwrap().clone();
        state.exit_snapshot = None;
        state.segments.borrow_mut().clear();
        state.icon_open = false;
        state.model_open = false;
        state.revealed = false;
        state.feedback = None;
        state.invalid = None;
        state.detail_motion.retarget(
            true,
            switching,
            !crate::ui::tab_strip::badge_motion_enabled(),
            Instant::now(),
        );
        state.detail_scroll.set_offset(gpui::point(px(0.), px(0.)));
        for (input, value) in [
            (&state.name, draft.name),
            (&state.url, draft.url),
            (&state.key, draft.key),
            (&state.model, String::new()),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        state
            .key
            .update(cx, |input, cx| input.set_masked(true, window, cx));
        state.name.update(cx, |input, cx| input.focus(window, cx));
        self.animate_settings_providers(window, cx);
        cx.notify();
    }

    fn close_settings_provider(
        &mut self,
        discard: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_settings_provider_inputs(cx);
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        if state.store.editor.is_none() || state.store.closing {
            return;
        }
        state.exit_snapshot = state.store.draft().cloned();
        if discard {
            if let Some(id) = state.store.editor.as_ref() {
                state.store.drafts.remove(id);
            }
        }
        // Keep the visible editor's InputStates during exit even when the draft was discarded.
        state.icon_open = false;
        state.model_open = false;
        state.store.closing = true;
        state.detail_motion.retarget(
            false,
            false,
            !crate::ui::tab_strip::badge_motion_enabled(),
            Instant::now(),
        );
        state.search.update(cx, |input, cx| input.focus(window, cx));
        self.animate_settings_providers(window, cx);
        cx.notify();
    }

    pub(crate) fn escape_settings_providers(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return false;
        };
        if state.icon_open {
            state.icon_open = false;
            state.icon_trigger.focus(window, cx);
            cx.notify();
            return true;
        }
        if state.model_open {
            state.model_open = false;
            cx.notify();
            return true;
        }
        if state.store.editor.is_some() {
            self.close_settings_provider(false, window, cx);
            return true;
        }
        false
    }

    fn animate_settings_providers(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.active_settings().and_then(|s| s.providers.as_ref()) else {
            return;
        };
        let generation = state.detail_motion.generation;
        let weak = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                let Some(state) = this
                    .active_settings_mut()
                    .and_then(|s| s.providers.as_mut())
                else {
                    return;
                };
                if state.detail_motion.generation != generation {
                    return;
                }
                let now = Instant::now();
                let running = state.detail_motion.running(now)
                    || state.icon_motion.running(now)
                    || state.model_motion.running(now)
                    || state
                        .segments
                        .borrow()
                        .values()
                        .any(|segment| segment.running(now))
                    || state
                        .hover_motion
                        .borrow()
                        .values()
                        .any(|motion| motion.running(now))
                    || state
                        .switch_motion
                        .borrow()
                        .values()
                        .any(|motion| motion.running(now));
                if !running && state.store.closing {
                    state.store.hide();
                    state.exit_snapshot = None;
                }
                cx.notify();
                if running {
                    this.animate_settings_providers(window, cx);
                }
            });
        });
        // Event callbacks are outside GPUI's layout/paint lifecycle. Notify the
        // owning view instead of request_animation_frame(), which reads current_view.
        cx.notify();
    }

    fn move_settings_provider_model(
        &mut self,
        key: &str,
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
        if !state.model_open {
            state.open_models();
        }
        let query = state.model.read(cx).value().to_string();
        let candidates = state.store.candidates(&query);
        let enabled: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter(|(_, (_, added))| !*added)
            .map(|(i, _)| i)
            .collect();
        if !enabled.is_empty() {
            let pos = state
                .model_active
                .and_then(|active| enabled.iter().position(|i| *i == active));
            let next = match key {
                "home" => 0,
                "end" => enabled.len() - 1,
                "up" => pos.map_or(enabled.len() - 1, |i| {
                    (i + enabled.len() - 1) % enabled.len()
                }),
                _ => pos.map_or(0, |i| (i + 1) % enabled.len()),
            };
            state.model_active = Some(enabled[next]);
            state.candidate_scroll.scroll_to_item(enabled[next]);
        }
        self.animate_settings_providers(window, cx);
        cx.notify();
    }

    fn submit_settings_provider_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        if state.store.closing {
            return;
        }
        if !state.model_open {
            state.open_models();
            cx.notify();
            return;
        }
        let query = state.model.read(cx).value().to_string();
        let candidates = state.store.candidates(&query);
        let value = state
            .model_active
            .and_then(|i| candidates.get(i))
            .filter(|(_, added)| !*added)
            .map(|(value, _)| value.clone())
            .or_else(|| {
                candidates
                    .iter()
                    .find(|(_, added)| !*added)
                    .map(|(value, _)| value.clone())
            })
            .or_else(|| candidates.is_empty().then(|| query.trim().to_string()));
        if let Some(value) = value {
            self.add_settings_provider_model(&value, window, cx);
        }
    }

    fn add_settings_provider_model(
        &mut self,
        value: &str,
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
        let added = state.store.add_model(value);
        state.feedback = Some(if added {
            L10nKey::ProvidersDirty
        } else {
            L10nKey::ProvidersDuplicateModel
        });
        if added {
            state
                .model
                .update(cx, |input, cx| input.set_value("", window, cx));
            state.model_open = false;
            state.model.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }
}
