use super::*;
use crate::core::config::Config;
use crate::ui::app::test_window::harness;
use crate::ui::settings::SettingsSection;
use gpui::TestAppContext;

#[gpui::test]
fn editor_events_keep_selection_drafts_and_configuration_isolated(cx: &mut TestAppContext) {
    let (app, mut vcx) = harness(cx);
    app.update_in(&mut vcx, |app, window, cx| {
        app.open_settings_section(SettingsSection::Providers, window, cx);
        let state = ProviderSettingsState::new(window, cx);
        app.active_settings_mut().unwrap().providers = Some(state);
        app.open_settings_provider("local", window, cx);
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
        app.open_settings_provider("local", window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.detail_motion.generation, generation);
        assert_eq!(state.name.read(cx).value(), "draft name");
        app.open_settings_provider("bai", window, cx);
        app.open_settings_provider("local", window, cx);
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
        assert_eq!(state.store.selection.as_deref(), Some("local"));
        app.open_settings_provider("local", window, cx);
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
        assert!(!state.store.drafts.contains_key("local"));
        // Reopening during exit must invalidate the old frame callback.
        app.open_settings_provider("bai", window, cx);
        let state = app.active_settings().unwrap().providers.as_ref().unwrap();
        assert_eq!(state.store.selection.as_deref(), Some("bai"));
        assert!(!state.store.closing);
        assert_eq!(
            serde_json::to_value(&cx.global::<Config>().0).unwrap(),
            before
        );
        app.close_settings_checked(window, cx);
    });
    vcx.run_until_parked();
}
