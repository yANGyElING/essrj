//! Config-backed provider editing with window-local, unsaved drafts.
mod clipped_overlay;
#[cfg(test)]
mod clipped_overlay_tests;
mod detail;
mod model;
mod motion;
mod picker;
#[cfg(test)]
mod tests;
mod thinking;
mod view;

use crate::ui::app::Tty7App;
use crate::ui::i18n::{L10nKey, t};
use gpui::{Context, Entity, EntityInputHandler as _, Subscription, Window, prelude::*, px};
use gpui_component::input::{InputEvent, InputState};
use model::Store;
use motion::Surface;
use std::time::Instant;
use std::{cell::RefCell, collections::HashMap};

/// Owns only a barrier established by this commit's persistence closure.
#[derive(Default)]
struct ProviderUpdate {
    committed_directory: Option<std::path::PathBuf>,
    #[cfg(test)]
    scratch: Option<tempfile::TempDir>,
}

impl ProviderUpdate {
    fn persist(&mut self, config: &crate::core::config::Config) -> std::io::Result<()> {
        #[cfg(not(test))]
        let directory = crate::core::provider_runtime::control_dir()
            .map_err(|_| std::io::Error::other("Cannot locate Pi provider control directory"))?;
        #[cfg(test)]
        let directory = {
            // GUI tests must never publish to the real managed-Pi control directory.
            self.scratch = Some(tempfile::tempdir()?);
            self.scratch.as_ref().unwrap().path().to_path_buf()
        };
        self.persist_with(config, &directory, |config| config.try_save())
    }

    fn persist_with(
        &mut self,
        config: &crate::core::config::Config,
        directory: &std::path::Path,
        save: impl FnOnce(&crate::core::config::Config) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        use tty7_core::core::managed_pi::{begin_provider_update, cancel_provider_update};
        begin_provider_update(directory)
            .map_err(|_| std::io::Error::other("Cannot establish Pi provider update barrier"))?;
        if let Err(error) = save(config) {
            // Never cancel a barrier unless this closure successfully established it.
            // Cancellation failure remains fail-closed and must not discard the draft.
            if cancel_provider_update(directory).is_err() {
                log::warn!(
                    "failed to release Pi provider update barrier after configuration save failed"
                );
            }
            return Err(error);
        }
        self.committed_directory = Some(directory.to_path_buf());
        Ok(())
    }

    fn finish(&self, config: &crate::core::config::Config) -> anyhow::Result<()> {
        if let Some(directory) = &self.committed_directory {
            // Do not use ordinary publication: it would try to claim our own barrier.
            tty7_core::core::managed_pi::finish_provider_update(config, directory)?;
        }
        // Pending-only deletions and rejected edits never ran persistence.
        Ok(())
    }
}

pub(crate) struct ProviderSettingsState {
    store: Store,
    exit_snapshot: Option<model::Provider>,
    name: Entity<InputState>,
    url: Entity<InputState>,
    key: Entity<InputState>,
    model: Entity<InputState>,
    thinking_model: Option<String>,
    thinking_provider: Entity<InputState>,
    thinking_template: Entity<InputState>,
    list_scroll: gpui::ScrollHandle,
    detail_scroll: gpui::ScrollHandle,
    candidate_scroll: gpui::ScrollHandle,
    detail_motion: Surface,
    icon_motion: Surface,
    model_motion: Surface,
    icon_open: bool,
    model_open: bool,
    model_selected_only: bool,
    model_trigger: gpui::FocusHandle,
    model_status: HashMap<String, String>,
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
    message: Option<String>,
    sync_update: Option<ProviderUpdate>,
    queries: HashMap<String, uuid::Uuid>,
    _subscriptions: Vec<Subscription>,
}

impl ProviderSettingsState {
    pub fn new(window: &mut Window, cx: &mut Context<Tty7App>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx));
        let url = cx.new(|cx| InputState::new(window, cx));
        let key = cx.new(|cx| InputState::new(window, cx).masked(true));
        let model =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(L10nKey::ProvidersModelSearch)));
        let thinking_provider = cx.new(|cx| InputState::new(window, cx));
        let thinking_template = cx.new(|cx| InputState::new(window, cx));
        let icon_trigger = cx.focus_handle().tab_index(0);
        let icon_group = cx.focus_handle();
        let model_group = cx.focus_handle();
        let mut subscriptions =
            vec![
                cx.on_focus_out(&icon_group, window, |this: &mut Tty7App, _, _, cx| {
                    if let Some(state) = this
                        .active_settings_mut()
                        .and_then(|s| s.providers.as_mut())
                    {
                        state.icon_open = false;
                    }
                    cx.notify();
                }),
            ];
        subscriptions.push(
            cx.observe_global::<crate::core::config::Config>(|this, cx| {
                let config = cx.global::<crate::core::config::Config>().clone();
                if let Some(state) = this
                    .active_settings_mut()
                    .and_then(|settings| settings.providers.as_mut())
                {
                    state.store.reconcile(&config);
                }
                cx.notify();
            }),
        );
        for (field, input) in [
            ("name", &name),
            ("url", &url),
            ("key", &key),
            ("model", &model),
            ("thinking-provider", &thinking_provider),
            ("thinking-template", &thinking_template),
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
                    if field.starts_with("thinking-") {
                        if !state.store.closing {
                            state.sync_thinking_inputs(cx);
                            state.feedback = Some(L10nKey::ProvidersDirty);
                            state.message = None;
                        }
                    } else if field == "model" {
                        state.open_models();
                    } else if !state.store.closing {
                        let connection_changed =
                            state.store.draft().is_some_and(|draft| match field {
                                "url" => draft.url != value,
                                "key" => draft.key != value,
                                _ => false,
                            });
                        if connection_changed {
                            if let Some(id) = state.store.editor.as_ref() {
                                state.queries.remove(id);
                                state.model_status.remove(id);
                            }
                        }
                        if let Some(draft) = state.store.draft_mut() {
                            match field {
                                "name" => draft.name = value,
                                "url" => draft.url = value,
                                "key" => draft.key = value,
                                _ => {}
                            }
                            state.feedback = Some(L10nKey::ProvidersDirty);
                            state.message = None;
                            state.invalid = None;
                        }
                    }
                    cx.notify();
                },
            ));
        }
        Self {
            store: Store::new(cx.global::<crate::core::config::Config>()),
            exit_snapshot: None,
            name,
            url,
            key,
            model,
            thinking_model: None,
            thinking_provider,
            thinking_template,
            list_scroll: gpui::ScrollHandle::new(),
            detail_scroll: gpui::ScrollHandle::new(),
            candidate_scroll: gpui::ScrollHandle::new(),
            detail_motion: Surface::hidden(),
            icon_motion: Surface::hidden(),
            model_motion: Surface::hidden(),
            icon_open: false,
            model_open: false,
            model_selected_only: false,
            model_trigger: cx.focus_handle().tab_index(0),
            model_status: HashMap::new(),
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
                ("context", 3),
                ("compression", 5),
                ("output", 4),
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
            message: None,
            sync_update: None,
            queries: HashMap::new(),
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn has_unsaved(&self) -> bool {
        self.store.has_unsaved()
    }

    pub(crate) fn first_provider_id(&self) -> Option<String> {
        self.store.records.first().map(|p| p.id.clone())
    }

    /// Whether a provider is open in the editor, which is what turns the
    /// section into a sub-page with a back button.
    pub(crate) fn editing(&self) -> bool {
        // `closing` is the exit animation: the page has already turned back
        // into the list, and what runs on is only the motion bookkeeping.
        self.store.editor.is_some() && !self.store.closing
    }

    /// The name the sub-page is titled with: the draft's, not the saved one.
    pub(crate) fn draft_name(&self) -> Option<String> {
        self.store
            .draft()
            .map(|draft| draft.name.trim().to_string())
            .filter(|name| !name.is_empty())
    }

    pub(crate) fn hide_for_navigation(&mut self) {
        self.store.hide();
        self.thinking_model = None;
        self.exit_snapshot = None;
        self.icon_open = false;
        self.model_open = false;
        self.detail_motion.reset();
        self.icon_motion.reset();
        self.model_motion.reset();
    }

    fn feedback_key(&self) -> L10nKey {
        self.feedback
            .filter(|key| *key != L10nKey::ProvidersDirty)
            .unwrap_or_else(|| {
                if self.store.editor_dirty() {
                    L10nKey::ProvidersDirty
                } else {
                    L10nKey::ProvidersUnchanged
                }
            })
    }

    fn finish_model_query(
        &mut self,
        id: &str,
        generation: uuid::Uuid,
        connection: &(String, String, usize),
        result: Result<Vec<String>, String>,
    ) {
        if self.queries.get(id) != Some(&generation) {
            return;
        }
        self.queries.remove(id);
        let current = self
            .store
            .drafts
            .get(id)
            .or_else(|| self.store.records.iter().find(|provider| provider.id == id));
        if !current.is_some_and(|draft| {
            draft.url == connection.0 && draft.key == connection.1 && draft.api == connection.2
        }) {
            return;
        }
        let message = match result {
            Ok(models) => {
                let empty = models.is_empty();
                self.store.replace_catalog(id, models);
                empty.then(|| t(L10nKey::ProvidersQueryEmpty).to_string())
            }
            Err(error) => Some(error),
        };
        if let Some(message) = message {
            self.model_status.insert(id.to_string(), message);
        } else {
            self.model_status.remove(id);
        }
    }

    fn model_candidates(&self, query: &str) -> Vec<(String, bool)> {
        self.store
            .candidates(query)
            .into_iter()
            .filter(|(_, selected)| !self.model_selected_only || *selected)
            .collect()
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
    fn provider_commit_feedback(
        &mut self,
        result: Result<(), model::StoreError>,
        config: crate::core::config::Config,
        update: ProviderUpdate,
        cx: &mut Context<Self>,
    ) {
        let mut failed_update = None;
        let mut synchronized = false;
        let message = match result {
            Ok(()) => {
                cx.set_global(config.clone());
                // A synchronization failure cannot undo an already committed Config.
                match update.finish(&config) {
                    Ok(()) => {
                        synchronized = update.committed_directory.is_some();
                        t(L10nKey::ProvidersSaved).to_string()
                    }
                    Err(_) => {
                        failed_update = Some(update);
                        t(L10nKey::ProvidersSyncFailed).to_string()
                    }
                }
            }
            Err(model::StoreError::Persistence) => t(L10nKey::ProvidersSaveFailed).to_string(),
            Err(model::StoreError::Conflict) => t(L10nKey::ProvidersConflict).to_string(),
            Err(model::StoreError::Unsaved) => t(L10nKey::ProvidersResolveDraft).to_string(),
            Err(model::StoreError::ReadOnly) => t(L10nKey::ProvidersReadOnly).to_string(),
            Err(model::StoreError::Validation(error)) => {
                use crate::core::agent_provider::ProviderFormError;
                t(match error {
                    ProviderFormError::NameRequired => L10nKey::ProvidersInvalidName,
                    ProviderFormError::BaseUrlNotHttp => L10nKey::ProvidersInvalidUrl,
                    ProviderFormError::ApiKeyRequired => L10nKey::ProvidersKeyRequired,
                    ProviderFormError::ModelRequired => L10nKey::ProvidersModelRequired,
                    ProviderFormError::ThinkingInvalid => L10nKey::ProvidersThinkingInvalid,
                    _ => L10nKey::ProvidersInvalidCapacity,
                })
                .to_string()
            }
        };
        if let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        {
            // Keep recovery available across pending-only deletes or rejected edits.
            if synchronized {
                state.sync_update = None;
            }
            if let Some(update) = failed_update {
                state.sync_update = Some(update);
            }
            state.feedback = None;
            state.message = Some(message);
        }
        cx.notify();
    }

    pub(super) fn provider_sync_blocked(&self) -> bool {
        if self
            .active_settings()
            .and_then(|settings| settings.providers.as_ref())
            .is_some_and(|state| state.sync_update.is_some())
        {
            return true;
        }
        #[cfg(not(test))]
        {
            let Ok(directory) = crate::core::provider_runtime::control_dir() else {
                return false;
            };
            match std::fs::symlink_metadata(directory.join("providers.block")) {
                Ok(_) => true,
                Err(error) => error.kind() != std::io::ErrorKind::NotFound,
            }
        }
        #[cfg(test)]
        false
    }

    pub(super) fn retry_settings_provider_sync(&mut self, cx: &mut Context<Self>) {
        let saved = cx.global::<crate::core::config::Config>().clone();
        let directory = self
            .active_settings()
            .and_then(|settings| settings.providers.as_ref())
            .and_then(|state| state.sync_update.as_ref())
            .and_then(|update| update.committed_directory.clone());
        #[cfg(test)]
        let scratch = tempfile::tempdir();
        let result = (|| -> anyhow::Result<()> {
            let directory = match directory {
                Some(directory) => directory,
                #[cfg(not(test))]
                None => crate::core::provider_runtime::control_dir()?,
                #[cfg(test)]
                None => scratch
                    .as_ref()
                    .map_err(|_| anyhow::anyhow!("No test control directory"))?
                    .path()
                    .to_path_buf(),
            };
            tty7_core::core::managed_pi::recover_provider_update(&saved, &directory)?;
            Ok(())
        })();
        if let Some(state) = self
            .active_settings_mut()
            .and_then(|settings| settings.providers.as_mut())
        {
            if result.is_ok() {
                state.sync_update = None;
            }
            state.feedback = None;
            state.message = Some(
                t(if result.is_ok() {
                    L10nKey::ProvidersSyncPublished
                } else {
                    L10nKey::ProvidersSyncRetryFailed
                })
                .to_string(),
            );
        }
        // Do not save inputs, reconcile the Store, or claim any pane adopted this revision.
        cx.notify();
    }

    pub(crate) fn save_settings_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_settings_provider_inputs(cx);
        let mut config = cx.global::<crate::core::config::Config>().clone();
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        if state.store.closing {
            return;
        }
        let mut update = ProviderUpdate::default();
        let result = state
            .store
            .save_with(&mut config, |config| update.persist(config));
        if result.is_ok() {
            if let Some(draft) = state.store.draft() {
                let values = [
                    (&state.name, draft.name.clone()),
                    (&state.url, draft.url.clone()),
                    (&state.key, draft.key.clone()),
                ];
                for (input, value) in values {
                    input.update(cx, |input, cx| input.set_value(value, window, cx));
                }
            }
        }
        self.provider_commit_feedback(result, config, update, cx);
    }

    fn change_settings_provider(
        &mut self,
        id: String,
        delete: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_settings_provider_inputs(cx);
        let expected = cx
            .global::<crate::core::config::Config>()
            .agent_providers
            .iter()
            .find(|provider| provider.id.to_string() == id)
            .map(|provider| provider.enabled);
        let disabling = expected == Some(true);
        if delete || disabling {
            let answer = window.prompt(
                gpui::PromptLevel::Warning,
                t(if delete {
                    L10nKey::ProvidersDeleteTitle
                } else {
                    L10nKey::ProvidersDisableTitle
                }),
                Some(t(L10nKey::ProvidersGlobalImpact)),
                &crate::ui::confirm_answers(
                    t(if delete {
                        L10nKey::Delete
                    } else {
                        L10nKey::ProvidersDisable
                    }),
                    t(L10nKey::Cancel),
                ),
                cx,
            );
            cx.spawn_in(window, async move |this, cx| {
                if !matches!(answer.await, Ok(0)) {
                    return;
                }
                let _ = this.update(cx, |this, cx| {
                    this.change_settings_provider_confirmed(&id, delete, expected, cx)
                });
            })
            .detach();
        } else {
            self.change_settings_provider_confirmed(&id, false, expected, cx);
        }
    }

    fn change_settings_provider_confirmed(
        &mut self,
        id: &str,
        delete: bool,
        expected: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let mut config = cx.global::<crate::core::config::Config>().clone();
        if config
            .agent_providers
            .iter()
            .find(|provider| provider.id.to_string() == id)
            .map(|provider| provider.enabled)
            != expected
        {
            self.provider_commit_feedback(
                Err(model::StoreError::Conflict),
                config,
                ProviderUpdate::default(),
                cx,
            );
            return;
        }
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        let mut update = ProviderUpdate::default();
        let result = if delete {
            state
                .store
                .delete_with(id, &mut config, |config| update.persist(config))
        } else {
            state
                .store
                .toggle_with(id, &mut config, |config| update.persist(config))
        };
        self.provider_commit_feedback(result, config, update, cx);
    }

    fn refresh_settings_provider_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::core::provider_models::{ModelListRequest, fetch_models};
        self.sync_settings_provider_inputs(cx);
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        if state.store.closing {
            return;
        }
        let Some(draft) = state.store.draft() else {
            return;
        };
        let id = draft.id.clone();
        if state.queries.contains_key(&id) {
            return;
        }
        let connection = (draft.url.clone(), draft.key.clone(), draft.api);
        let request = ModelListRequest {
            base_url: connection.0.clone(),
            api_key: draft.key.to_owned(),
            format: crate::core::agent_provider::ApiFormat::ALL[connection.2],
        };
        let generation = uuid::Uuid::new_v4();
        state.queries.insert(id.clone(), generation);
        state.model_status.remove(&id);
        state.open_models();
        let task = cx.background_executor().spawn(fetch_models(request));
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, _window, cx| {
                let Some(state) = this
                    .active_settings_mut()
                    .and_then(|s| s.providers.as_mut())
                else {
                    return;
                };
                // ModelListError exposes only sanitized diagnostics.
                state.finish_model_query(
                    &id,
                    generation,
                    &connection,
                    result.map_err(|error| error.to_string()),
                );
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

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
        state.sync_thinking_inputs(cx);
        let name = state.name.read(cx).value().to_string();
        let url = state.url.read(cx).value().to_string();
        let key = state.key.read(cx).value().to_string();
        let connection_changed = state
            .store
            .draft()
            .is_some_and(|draft| draft.url != url || draft.key != key);
        if connection_changed {
            if let Some(id) = state.store.editor.as_ref() {
                state.queries.remove(id);
                state.model_status.remove(id);
            }
        }
        if let Some(draft) = state.store.draft_mut() {
            draft.name = name;
            draft.url = url;
            draft.key = key;
        }
    }

    pub(crate) fn open_settings_provider(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_settings_provider_inputs(cx);
        let config = cx.global::<crate::core::config::Config>().clone();
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        state.store.reconcile(&config);
        let switching = state.store.editor.is_some();
        let first_open = state.store.selection.is_none();
        if !state.store.open(id) {
            return;
        }
        let draft = state.store.draft().unwrap().clone();
        state.exit_snapshot = None;
        state.thinking_model = None;
        state.segments.borrow_mut().clear();
        state.icon_open = false;
        if first_open || !switching {
            state.open_models();
        }
        state.model_active = None;
        state.model_selected_only = false;
        state.revealed = false;
        state.feedback = None;
        state.message = None;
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
        // The sub-page starts at the top of its own content, the way the demo
        // swaps one page for another; the list's own position is kept for the
        // back button.
        if let Some(settings) = self.active_settings_mut() {
            settings.enter_subpage();
        }
        cx.notify();
    }

    pub(crate) fn close_settings_provider(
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
        state.thinking_model = None;
        if discard {
            if let Some(id) = state.store.editor.clone() {
                state.queries.remove(&id);
                state.model_status.remove(&id);
                state.store.discard(&id);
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
        self.animate_settings_providers(window, cx);
        if let Some(settings) = self.active_settings_mut() {
            settings
                .content_scroll
                .set_offset(gpui::point(px(0.), px(0.)));
        }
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
        if state.thinking_model.is_some() && state.model_open {
            state.thinking_model = None;
            state.model.update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
            return true;
        }
        if state.model_open {
            state.model_open = false;
            state.model_trigger.focus(window, cx);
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
        let candidates = state.model_candidates(&query);
        let enabled: Vec<_> = (0..candidates.len()).collect();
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
        let candidates = state.model_candidates(&query);
        let value = state
            .model_active
            .and_then(|i| candidates.get(i))
            .or_else(|| candidates.first())
            .map(|(value, _)| value.clone());
        if let Some(value) = value {
            self.toggle_settings_provider_model(&value, window, cx);
        } else if !state.model_selected_only && !query.trim().is_empty() {
            self.add_settings_provider_model(query.trim(), window, cx);
        }
    }

    #[cfg(test)]
    fn toggle_settings_provider_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        if state.store.closing {
            return;
        }
        if state.model_open {
            state.model_open = false;
            state.model_trigger.focus(window, cx);
        } else {
            state.open_models();
            state.model.update(cx, |input, cx| input.focus(window, cx));
        }
        self.animate_settings_providers(window, cx);
        cx.notify();
    }

    #[cfg(test)]
    fn collapse_settings_provider_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self
            .active_settings_mut()
            .and_then(|s| s.providers.as_mut())
        else {
            return;
        };
        if state.store.closing {
            return;
        }
        state.model_open = false;
        state.model_trigger.focus(window, cx);
        cx.notify();
    }

    fn filter_settings_provider_models(
        &mut self,
        selected_only: bool,
        _window: &mut Window,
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
        state.model_selected_only = selected_only;
        state.model_active = None;
        state
            .candidate_scroll
            .set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    fn toggle_settings_provider_model(
        &mut self,
        value: &str,
        _window: &mut Window,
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
        let Some(draft) = state.store.draft_mut() else {
            return;
        };
        if let Some(index) = draft.models.iter().position(|model| model == value) {
            draft.remove_model(index);
            if state.thinking_model.as_deref() == Some(value) {
                state.thinking_model = None;
            }
        } else {
            state.store.add_model(value);
        }
        state.feedback = Some(L10nKey::ProvidersDirty);
        state.message = None;
        cx.notify();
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
        state.message = None;
        state.feedback = Some(if added {
            L10nKey::ProvidersDirty
        } else {
            L10nKey::ProvidersDuplicateModel
        });
        if added {
            state
                .model
                .update(cx, |input, cx| input.set_value("", window, cx));
            state.open_models();
            state.model.update(cx, |input, cx| input.focus(window, cx));
        }
        cx.notify();
    }
}
