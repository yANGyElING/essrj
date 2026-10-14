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
        let mut update = ProviderUpdate::default();
        let result = state.store.save_with(&mut config, |next| {
            update.persist_with(next, directory.path(), |next| {
                std::fs::write(&saved_path, serde_json::to_vec(&next.0).unwrap())
            })
        });
        assert_eq!(result, Ok(()));
        assert_eq!(config.agent_providers[0].name, "committed name");
        assert!(!state.store.has_unsaved());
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
        assert!(!directory.path().join("providers.block").exists());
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
