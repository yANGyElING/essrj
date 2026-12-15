use super::*;
use crate::core::config::Config;
use crate::ui::app::test_window::harness;
use crate::ui::settings::SettingsSection;
use gpui::TestAppContext;

#[test]
fn provider_barrier_failure_never_saves_or_releases_another_update() {
    let directory = tempfile::tempdir().unwrap();
    let barrier = directory.path().join("providers.block");
    std::fs::write(&barrier, b"another update").unwrap();
    let mut config = model::test_config();
    let before = config.agent_providers.clone();
    let mut store = Store::new(&config);
    store.open(&config.agent_providers[0].id.to_string());
    store.draft_mut().unwrap().name = "keep this draft".into();
    let mut update = ProviderUpdate::default();
    let mut saved = false;
    let result = store.save_with(&mut config, |next| {
        update.persist_with(next, directory.path(), |_| {
            saved = true;
            Ok(())
        })
    });
    assert_eq!(result, Err(model::StoreError::Persistence));
    assert!(!saved);
    assert_eq!(config.agent_providers, before);
    assert_eq!(store.draft().unwrap().name, "keep this draft");
    update.finish(&config).unwrap();
    assert_eq!(std::fs::read(&barrier).unwrap(), b"another update");
}

#[test]
fn provider_save_failure_cancels_its_barrier_and_preserves_the_draft() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = model::test_config();
    let before = config.agent_providers.clone();
    let mut store = Store::new(&config);
    store.open(&config.agent_providers[0].id.to_string());
    store.draft_mut().unwrap().name = "retry this draft".into();
    let mut update = ProviderUpdate::default();
    let result = store.save_with(&mut config, |next| {
        update.persist_with(next, directory.path(), |_| {
            assert!(directory.path().join("providers.block").exists());
            Err(std::io::Error::other("injected config save failure"))
        })
    });
    assert_eq!(result, Err(model::StoreError::Persistence));
    assert_eq!(config.agent_providers, before);
    assert_eq!(store.draft().unwrap().name, "retry this draft");
    assert!(!directory.path().join("providers.block").exists());
    update.finish(&config).unwrap();
    assert!(!directory.path().join("providers.json").exists());
}

#[test]
fn provider_toggle_and_delete_finish_their_owned_barriers() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = model::test_config();
    let id = config.agent_providers[0].id.to_string();
    let mut store = Store::new(&config);
    for delete in [false, true] {
        let mut update = ProviderUpdate::default();
        let persist = |next: &Config| {
            update.persist_with(next, directory.path(), |_| {
                assert!(directory.path().join("providers.block").exists());
                Ok(())
            })
        };
        if delete {
            store.delete_with(&id, &mut config, persist).unwrap();
        } else {
            store.toggle_with(&id, &mut config, persist).unwrap();
            assert!(!config.agent_providers[0].enabled);
        }
        assert!(directory.path().join("providers.block").exists());
        update.finish(&config).unwrap();
        assert!(!directory.path().join("providers.block").exists());
        let snapshot: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directory.path().join("providers.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            snapshot["providers"].as_array().unwrap().len(),
            if delete { 1 } else { 2 }
        );
        if !delete {
            assert_eq!(snapshot["providers"][0]["enabled"], false);
        }
    }
}

#[test]
fn pending_provider_delete_never_runs_persistence_or_finishes_another_barrier() {
    let directory = tempfile::tempdir().unwrap();
    let barrier = directory.path().join("providers.block");
    std::fs::write(&barrier, b"another update").unwrap();
    let mut config = model::test_config();
    let before = config.agent_providers.clone();
    let mut store = Store::new(&config);
    let id = store.add("pending");
    let update = ProviderUpdate::default();
    store
        .delete_with(&id, &mut config, |_| panic!("pending delete must not save"))
        .unwrap();
    update.finish(&config).unwrap();
    assert_eq!(config.agent_providers, before);
    assert_eq!(std::fs::read(&barrier).unwrap(), b"another update");
    assert!(!directory.path().join("providers.json").exists());
}

#[gpui::test]
fn provider_publish_failure_keeps_committed_config_and_reports_sync_failure(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().unwrap();
    // A directory in place of the snapshot deterministically rejects publication.
    std::fs::create_dir(directory.path().join("providers.json")).unwrap();
    let saved_path = directory.path().join("saved-config.json");
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        cx.set_global(model::test_config());
        app.open_settings_section(SettingsSection::Providers, window, cx);
        app.active_settings_mut().unwrap().providers = Some(ProviderSettingsState::new(window, cx));
        let mut config = cx.global::<Config>().clone();
        app.open_settings_provider(&config.agent_providers[0].id.to_string(), window, cx);
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        state.store.draft_mut().unwrap().name = "committed name".into();
        state
            .store
            .draft_mut()
            .unwrap()
            .select_thinking_mode("test-model", 1);
        let mut update = ProviderUpdate::default();
        let result = state.store.save_with(&mut config, |next| {
            update.persist_with(next, directory.path(), |next| {
                std::fs::write(&saved_path, serde_json::to_vec(&next.0).unwrap())
            })
        });
        assert_eq!(result, Ok(()));
        assert_eq!(config.agent_providers[0].name, "committed name");
        assert!(!state.store.has_unsaved());
        assert_eq!(
            config.agent_providers[0]
                .thinking_overrides
                .get("test-model"),
            Some(&crate::core::agent_provider::ThinkingOverride::Disabled)
        );
        app.provider_commit_feedback(result, config, update, cx);
        assert_eq!(
            std::fs::read(&saved_path).unwrap(),
            serde_json::to_vec(&cx.global::<Config>().0).unwrap()
        );
        assert_eq!(
            cx.global::<Config>().agent_providers[0].name,
            "committed name"
        );
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(
            state.message.as_deref(),
            Some(t(L10nKey::ProvidersSyncFailed))
        );
        assert!(directory.path().join("providers.block").exists());
    });
    vcx.run_until_parked();
    assert!(directory.path().join("providers.block").exists());
    app.update_in(&mut vcx, |app, window, cx| {
        let saved = std::fs::read(&saved_path).unwrap();
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        // Retry must not implicitly persist new edits, including pending InputState events.
        state.store.draft_mut().unwrap().name = "unsaved next name".into();
        state
            .name
            .update(cx, |input, cx| input.set_value("unsaved input", window, cx));
        app.retry_settings_provider_sync(cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert!(state.sync_update.is_some());
        assert_eq!(
            state.message.as_deref(),
            Some(t(L10nKey::ProvidersSyncRetryFailed))
        );
        assert_eq!(std::fs::read(&saved_path).unwrap(), saved);
        assert!(directory.path().join("providers.block").exists());
        std::fs::remove_dir(directory.path().join("providers.json")).unwrap();
        app.retry_settings_provider_sync(cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert!(state.sync_update.is_none());
        assert!(state.store.has_unsaved());
        assert_eq!(state.store.draft().unwrap().name, "unsaved next name");
        assert_eq!(state.name.read(cx).value(), "unsaved input");
        assert_eq!(
            state.message.as_deref(),
            Some(t(L10nKey::ProvidersSyncPublished))
        );
        assert_eq!(std::fs::read(&saved_path).unwrap(), saved);
        assert_eq!(
            cx.global::<Config>().agent_providers[0].name,
            "committed name"
        );
        let published: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directory.path().join("providers.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            published["providers"][0]["providerUuid"],
            cx.global::<Config>().agent_providers[0].id.to_string()
        );
        assert_eq!(
            cx.global::<Config>().agent_providers[0]
                .thinking_overrides
                .get("test-model"),
            Some(&crate::core::agent_provider::ThinkingOverride::Disabled)
        );
        assert!(!directory.path().join("providers.block").exists());
    });
    vcx.run_until_parked();
}

#[gpui::test]
fn thinking_editor_keyboard_profiles_template_cancel_and_api_error(cx: &mut TestAppContext) {
    use crate::core::agent_provider::{ThinkingOverride, ThinkingProfile};
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        cx.set_global(model::test_config());
        app.open_settings_section(SettingsSection::Providers, window, cx);
        app.active_settings_mut().unwrap().providers = Some(ProviderSettingsState::new(window, cx));
        app.open_settings_provider(&uuid::Uuid::from_u128(1).to_string(), window, cx);
        app.open_provider_thinking("test-model", window, cx);
    });
    vcx.simulate_resize(gpui::size(px(1400.), px(1200.)));
    vcx.run_until_parked();
    let custom = vcx
        .debug_bounds("provider-thinking-mode-3")
        .expect("Custom control is visible");
    vcx.simulate_click(custom.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    let low = vcx
        .debug_bounds("provider-thinking-level-low")
        .expect("Low control is visible");
    vcx.simulate_click(low.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, _, _| {
        let draft = app.active_settings().unwrap().providers.as_ref().unwrap().store.draft().unwrap();
        assert!(matches!(draft.thinking_overrides.get("test-model"), Some(ThinkingOverride::Custom { levels, .. }) if !levels.iter().any(|level| level == "low")));
    });
    vcx.simulate_keystrokes("space");
    vcx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("space").unwrap(),
    });
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, _, _| {
        let draft = app.active_settings().unwrap().providers.as_ref().unwrap().store.draft().unwrap();
        assert!(matches!(draft.thinking_overrides.get("test-model"), Some(ThinkingOverride::Custom { levels, .. }) if levels.iter().any(|level| level == "low")));
    });
    vcx.simulate_keystrokes("enter");
    vcx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("enter").unwrap(),
    });
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, _, _| {
        let draft = app.active_settings().unwrap().providers.as_ref().unwrap().store.draft().unwrap();
        assert!(matches!(draft.thinking_overrides.get("test-model"), Some(ThinkingOverride::Custom { levels, .. }) if !levels.iter().any(|level| level == "low")));
    });
    let qwen = vcx
        .debug_bounds("provider-thinking-profile-4")
        .expect("Qwen profile is visible");
    vcx.simulate_click(qwen.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    vcx.simulate_keystrokes("space");
    vcx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("space").unwrap(),
    });
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, _, _| {
        let draft = app
            .active_settings()
            .unwrap()
            .providers
            .as_ref()
            .unwrap()
            .store
            .draft()
            .unwrap();
        assert_eq!(
            draft.thinking_overrides.get("test-model"),
            Some(&ThinkingOverride::Custom {
                profile: ThinkingProfile::Qwen,
                levels: vec!["off".into(), "high".into()],
            })
        );
    });
    let responses = vcx.debug_bounds("provider-thinking-profile-0").unwrap();
    vcx.simulate_click(responses.center(), gpui::Modifiers::none());
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, window, cx| {
        let state = app.active_settings_mut().unwrap().providers.as_mut().unwrap();
        let draft = state.store.draft_mut().unwrap();
        assert!(matches!(draft.thinking_overrides.get("test-model"), Some(ThinkingOverride::Custom { profile: ThinkingProfile::Qwen, .. })));
        // Existing declarations are not rewritten when a later API change invalidates them.
        draft.select_segment("api", 1);
        assert!(thinking::invalid_thinking(draft, "test-model"));
        draft.select_segment("api", 0);
        draft.select_thinking_mode("test-model", 2);
        state.thinking_provider.update(cx, |input, cx| input.set_value("openai", window, cx));
        state.thinking_template.update(cx, |input, cx| input.set_value("gpt-5", window, cx));
        // Save/input synchronization must not depend on queued Change delivery.
        app.sync_settings_provider_inputs(cx);
        let draft = app.active_settings().unwrap().providers.as_ref().unwrap().store.draft().unwrap();
        assert!(matches!(draft.thinking_overrides.get("test-model"), Some(ThinkingOverride::Template { provider, model, .. }) if provider == "openai" && model == "gpt-5"));
        app.close_settings_provider(true, window, cx);
        assert!(cx.global::<Config>().agent_providers[0].thinking_overrides.is_empty());
        app.open_settings_provider(&uuid::Uuid::from_u128(1).to_string(), window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert!(state.thinking_model.is_none());
        assert!(state.store.draft().unwrap().thinking_overrides.is_empty());
    });
    vcx.run_until_parked();
}

#[gpui::test]
fn compact_picker_bounds_and_checkbox_hit_target_match_in_both_themes(cx: &mut TestAppContext) {
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        cx.set_global(model::test_config());
        app.open_settings_section(SettingsSection::Providers, window, cx);
        app.active_settings_mut().unwrap().providers = Some(ProviderSettingsState::new(window, cx));
        app.open_settings_provider(&uuid::Uuid::from_u128(1).to_string(), window, cx);
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        state.store.replace_catalog(
            &uuid::Uuid::from_u128(1).to_string(),
            vec!["test-model".into(), "second-model".into()],
        );
        state
            .detail_motion
            .retarget(true, false, true, Instant::now());
        state.model_motion.enter_popover(true, Instant::now());
    });
    for mode in [
        gpui_component::ThemeMode::Light,
        gpui_component::ThemeMode::Dark,
    ] {
        app.update_in(&mut vcx, |_, window, cx| {
            gpui_component::Theme::change(mode, Some(window), cx)
        });
        vcx.simulate_resize(gpui::size(px(1400.), px(1000.)));
        vcx.run_until_parked();
        let search = vcx
            .debug_bounds("provider-model-search")
            .expect("model search");
        let first = vcx
            .debug_bounds("provider-model-option-0")
            .expect("first option");
        let second = vcx
            .debug_bounds("provider-model-option-1")
            .expect("second option");
        assert!(search.size.height >= px(24.));
        assert!(first.size.height >= px(36.));
        vcx.simulate_click(second.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        let save = vcx
            .debug_bounds("provider-save")
            .expect("floating save bar");
        assert!(save.bottom() <= px(1000.));
        app.update_in(&mut vcx, |app, _, _| {
            let state = app.active_settings().unwrap().providers.as_ref().unwrap();
            assert!(state.model_open);
            assert!(
                state
                    .store
                    .draft()
                    .unwrap()
                    .models
                    .contains(&"second-model".into())
            );
        });
        vcx.simulate_click(second.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, _| {
            let state = app.active_settings().unwrap().providers.as_ref().unwrap();
            assert!(state.model_open);
            assert_eq!(state.store.draft().unwrap().models, ["test-model"]);
        });
    }
}

#[gpui::test]
fn minimum_font_reveal_hitbox_survives_the_input_clip(cx: &mut TestAppContext) {
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        let mut config = model::test_config();
        config.ui_font_size = 12.;
        cx.set_global(config);
        window.set_rem_size(px(12.));
        app.open_settings_section(SettingsSection::Providers, window, cx);
        app.active_settings_mut().unwrap().providers = Some(ProviderSettingsState::new(window, cx));
        app.open_settings_provider(&uuid::Uuid::from_u128(1).to_string(), window, cx);
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        state
            .detail_motion
            .retarget(true, false, true, Instant::now());
        state.model_motion.enter_popover(true, Instant::now());
    });
    vcx.simulate_resize(gpui::size(px(1400.), px(1000.)));
    vcx.run_until_parked();
    let input = vcx.debug_bounds("provider-input-key").expect("key input");
    let reveal = vcx.debug_bounds("provider-reveal-key").expect("reveal");
    assert!(input.size.height >= px(26.));
    assert!(reveal.size.height >= px(24.));
    assert!(reveal.origin.y >= input.origin.y + px(1.));
    assert!(reveal.bottom() <= input.bottom() - px(1.));
    // Exercise both edges through the parent's actual content mask, not just bounds.
    for y in [reveal.origin.y + px(0.25), reveal.bottom() - px(0.25)] {
        app.update_in(&mut vcx, |app, _, _| {
            app.active_settings_mut()
                .unwrap()
                .providers
                .as_mut()
                .unwrap()
                .revealed = false;
        });
        vcx.simulate_click(gpui::point(reveal.center().x, y), gpui::Modifiers::none());
        vcx.run_until_parked();
        app.update_in(&mut vcx, |app, _, _| {
            assert!(
                app.active_settings()
                    .unwrap()
                    .providers
                    .as_ref()
                    .unwrap()
                    .revealed
            );
        });
    }
}

#[gpui::test]
fn review_regressions_preserve_selection_and_invalidate_discarded_requests(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        cx.set_global(model::test_config());
        app.open_settings_section(SettingsSection::Providers, window, cx);
        app.active_settings_mut().unwrap().providers = Some(ProviderSettingsState::new(window, cx));
        let first = uuid::Uuid::from_u128(1).to_string();
        let second = uuid::Uuid::from_u128(2).to_string();
        app.open_settings_provider(&first, window, cx);
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        state
            .store
            .replace_catalog(&first, vec!["test-model".into(), "unselected".into()]);
        app.open_provider_thinking("unselected", window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.thinking_model.as_deref(), Some("unselected"));
        assert_eq!(state.store.draft().unwrap().models, ["test-model"]);
        app.open_settings_provider(&second, window, cx);
        app.open_settings_provider(&first, window, cx);
        assert_eq!(
            app.active_settings()
                .unwrap()
                .providers
                .as_ref()
                .unwrap()
                .feedback_key(),
            L10nKey::ProvidersUnchanged
        );
        app.toggle_settings_provider_model("unselected", window, cx);
        app.open_settings_provider(&second, window, cx);
        app.open_settings_provider(&first, window, cx);
        assert_eq!(
            app.active_settings()
                .unwrap()
                .providers
                .as_ref()
                .unwrap()
                .feedback_key(),
            L10nKey::ProvidersDirty
        );
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        state.queries.insert(first.clone(), uuid::Uuid::new_v4());
        state
            .model_status
            .insert(first.clone(), "discard this error".into());
        app.close_settings_provider(true, window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert!(!state.queries.contains_key(&first));
        assert!(!state.model_status.contains_key(&first));
        app.open_settings_provider(&first, window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.feedback_key(), L10nKey::ProvidersUnchanged);
        assert_eq!(
            state.store.catalog().unwrap(),
            &["test-model", "unselected"]
        );
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        let pending = state.store.add("new unsaved provider");
        app.open_settings_provider(&pending, window, cx);
        assert_eq!(
            app.active_settings()
                .unwrap()
                .providers
                .as_ref()
                .unwrap()
                .feedback_key(),
            L10nKey::ProvidersDirty
        );
    });
}

#[gpui::test]
fn model_picker_continuous_selection_filter_collapse_and_cancel(cx: &mut TestAppContext) {
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        cx.set_global(model::test_config());
        app.open_settings_section(SettingsSection::Providers, window, cx);
        app.active_settings_mut().unwrap().providers = Some(ProviderSettingsState::new(window, cx));
        let first = uuid::Uuid::from_u128(1).to_string();
        app.open_settings_provider(&first, window, cx);
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        state
            .store
            .replace_catalog(&first, vec!["test-model".into(), "second-model".into()]);
        assert!(state.model_open);
        let before = cx.global::<Config>().agent_providers.clone();
        app.toggle_settings_provider_model("second-model", window, cx);
        app.toggle_settings_provider_model("test-model", window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert!(state.model_open);
        assert_eq!(state.store.draft().unwrap().models, ["second-model"]);
        app.filter_settings_provider_models(true, window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.model_candidates(""), [("second-model".into(), true)]);
        assert!(state.model_candidates("test").is_empty());
        app.collapse_settings_provider_models(window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert!(!state.model_open);
        assert!(state.model_trigger.is_focused(window));
        app.toggle_settings_provider_picker(window, cx);
        assert!(
            app.active_settings()
                .unwrap()
                .providers
                .as_ref()
                .unwrap()
                .model_open
        );
        app.filter_settings_provider_models(false, window, cx);
        app.add_settings_provider_model("manual-model", window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert!(state.model_open);
        assert!(state.model.read(cx).value().is_empty());
        assert_eq!(
            state.store.draft().unwrap().models,
            ["second-model", "manual-model"]
        );
        app.open_settings_provider(&uuid::Uuid::from_u128(2).to_string(), window, cx);
        app.open_settings_provider(&first, window, cx);
        assert_eq!(
            app.active_settings()
                .unwrap()
                .providers
                .as_ref()
                .unwrap()
                .store
                .draft()
                .unwrap()
                .models,
            ["second-model", "manual-model"]
        );
        assert_eq!(cx.global::<Config>().agent_providers, before);
        app.close_settings_provider(true, window, cx);
        app.open_settings_provider(&first, window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.store.draft().unwrap().models, ["test-model"]);
        assert_eq!(
            state.store.catalog().unwrap(),
            &["test-model", "second-model"]
        );
    });
    vcx.run_until_parked();
}

#[gpui::test]
fn catalog_completions_reject_stale_and_changed_connections_without_focus_stealing(
    cx: &mut TestAppContext,
) {
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        cx.set_global(model::test_config());
        app.open_settings_section(SettingsSection::Providers, window, cx);
        app.active_settings_mut().unwrap().providers = Some(ProviderSettingsState::new(window, cx));
        let first = uuid::Uuid::from_u128(1).to_string();
        app.open_settings_provider(&first, window, cx);
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        let draft = state.store.draft().unwrap();
        let connection = (draft.url.clone(), draft.key.clone(), draft.api);
        let stale = uuid::Uuid::new_v4();
        let current = uuid::Uuid::new_v4();
        state.queries.insert(first.clone(), current);
        state.finish_model_query(&first, stale, &connection, Ok(vec!["stale".into()]));
        assert_eq!(state.queries.get(&first), Some(&current));
        assert_eq!(state.store.catalog().unwrap(), &["test-model"]);
        state.store.draft_mut().unwrap().key = "changed-key".into();
        state.finish_model_query(
            &first,
            current,
            &connection,
            Ok(vec!["wrong-connection".into()]),
        );
        assert!(state.store.catalog().is_none());
        assert!(state.queries.is_empty());
        state.store.draft_mut().unwrap().key = "test-only-key".to_owned();
        state.queries.insert(first.clone(), current);
        state.finish_model_query(
            &first,
            current,
            &connection,
            Err("sanitized failure".into()),
        );
        assert_eq!(state.store.catalog().unwrap(), &["test-model"]);
        assert_eq!(state.model_status[&first], "sanitized failure");
        state.queries.insert(first.clone(), current);
        app.open_settings_provider(&uuid::Uuid::from_u128(2).to_string(), window, cx);
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        state.model_open = false;
        state.finish_model_query(&first, current, &connection, Ok(vec!["remote".into()]));
        assert!(!state.model_open);
        assert_eq!(state.store.draft().unwrap().models, ["test-model"]);
        app.open_settings_provider(&first, window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.store.catalog().unwrap(), &["remote"]);
        assert_eq!(state.store.draft().unwrap().models, ["test-model"]);
        assert!(!state.model_status.contains_key(&first));
    });
    vcx.run_until_parked();
}

#[gpui::test]
fn editor_events_keep_selection_drafts_and_configuration_isolated(cx: &mut TestAppContext) {
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        cx.set_global(model::test_config());
        app.open_settings_section(SettingsSection::Providers, window, cx);
        let state = ProviderSettingsState::new(window, cx);
        app.active_settings_mut().unwrap().providers = Some(state);
        app.open_settings_provider(&uuid::Uuid::from_u128(1).to_string(), window, cx);
    });
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, window, cx| {
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        state
            .name
            .update(cx, |input, cx| input.set_value("draft name", window, cx));
        state.url.update(cx, |input, cx| {
            input.set_value("https://draft.example/v1", window, cx)
        });
        state.key.update(cx, |input, cx| {
            input.set_value("draft-example-key", window, cx)
        });
    });
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, window, cx| {
        let before = serde_json::to_value(&cx.global::<Config>().0).unwrap();
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        let generation = state.detail_motion.generation;
        let local = uuid::Uuid::from_u128(1).to_string();
        let other = uuid::Uuid::from_u128(2).to_string();
        app.open_settings_provider(&local, window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.detail_motion.generation, generation);
        assert_eq!(state.name.read(cx).value(), "draft name");
        app.open_settings_provider(&other, window, cx);
        app.open_settings_provider(&local, window, cx);
        assert_eq!(
            app.active_settings()
                .unwrap()
                .providers
                .as_ref()
                .unwrap()
                .name
                .read(cx)
                .value(),
            "draft name"
        );
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.url.read(cx).value(), "https://draft.example/v1");
        assert_eq!(state.key.read(cx).value(), "draft-example-key");
        app.navigate_settings(SettingsSection::General, None, window, cx);
        app.navigate_settings(SettingsSection::Providers, None, window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert!(state.store.editor.is_none());
        assert_eq!(state.store.selection.as_deref(), Some(local.as_str()));
        app.open_settings_provider(&local, window, cx);
        assert_eq!(
            app.active_settings()
                .unwrap()
                .providers
                .as_ref()
                .unwrap()
                .name
                .read(cx)
                .value(),
            "draft name"
        );
        app.close_settings_provider(true, window, cx);
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        assert!(state.store.closing);
        assert_eq!(state.exit_snapshot.as_ref().unwrap().name, "draft name");
        assert!(!state.store.drafts.contains_key(&local));
        // Reopening during exit must invalidate the old frame callback.
        app.open_settings_provider(&other, window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.store.selection.as_deref(), Some(other.as_str()));
        assert!(!state.store.closing);
        assert_eq!(
            serde_json::to_value(&cx.global::<Config>().0).unwrap(),
            before
        );
        app.close_settings_checked(window, cx);
    });
    vcx.run_until_parked();
}

#[gpui::test]
fn close_prompts_and_new_cancel_removes_only_current_draft(cx: &mut TestAppContext) {
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        cx.set_global(model::test_config());
        app.open_settings_section(SettingsSection::Providers, window, cx);
        app.active_settings_mut().unwrap().providers = Some(ProviderSettingsState::new(window, cx));
        app.open_settings_provider(&uuid::Uuid::from_u128(1).to_string(), window, cx);
        let state = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap();
        state
            .name
            .update(cx, |input, cx| input.set_value("keep me", window, cx));
    });
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, window, cx| {
        app.close_settings_checked(window, cx)
    });
    assert!(vcx.has_pending_prompt());
    vcx.simulate_prompt_answer(t(L10nKey::SettingsKeepEditing));
    vcx.run_until_parked();
    app.update_in(&mut vcx, |app, window, cx| {
        assert!(app.active_settings().is_some());
        let id = app
            .active_settings_mut()
            .unwrap()
            .providers
            .as_mut()
            .unwrap()
            .store
            .add("new");
        app.open_settings_provider(&id, window, cx);
        app.close_settings_provider(true, window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert!(!state.store.records.iter().any(|provider| provider.id == id));
        assert_eq!(
            state.store.drafts[&uuid::Uuid::from_u128(1).to_string()].name,
            "keep me"
        );
        app.close_settings_checked(window, cx);
    });
    assert!(vcx.has_pending_prompt());
    vcx.simulate_prompt_answer(t(L10nKey::EditorDiscard));
    vcx.run_until_parked();
    app.update(&mut vcx, |app, cx| {
        assert!(app.active_settings().is_none());
        assert_eq!(cx.global::<Config>().agent_providers.len(), 2);
        assert_eq!(cx.global::<Config>().agent_providers[0].name, "Test 1");
    });
}
