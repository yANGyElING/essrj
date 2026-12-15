use super::*;
use crate::core::provider_runtime::{self as runtime, RouteAck, RouteState};

fn put(directory: &std::path::Path, name: &str, value: serde_json::Value) {
    std::fs::write(directory.join(name), serde_json::to_vec(&value).unwrap()).unwrap();
}

fn acknowledge(directory: &std::path::Path, pane: u64) -> RouteAck {
    let RouteState::Waiting(target) = runtime::read_state_at(pane, directory).unwrap() else {
        panic!("new route must await a matching ACK");
    };
    let ack = RouteAck {
        v: 3,
        pane_id: pane,
        instance_id: target.instance_id,
        selection_revision: target.selection_revision,
        config_revision: target.config_revision,
        provider_uuid: target.provider_uuid,
        id: target.id,
        status: "adopted".into(),
        error: None,
        thinking: None,
    };
    put(
        directory,
        &format!("ack-{pane}"),
        serde_json::to_value(&ack).unwrap(),
    );
    ack
}

#[gpui::test]
fn model_command_selections_adopt_the_saved_default_only_for_known_providers(
    cx: &mut gpui::TestAppContext,
) {
    let (app, mut vcx) = crate::ui::app::test_window::harness(cx);
    app.update(&mut vcx, |app, cx| {
        let provider = AgentProvider {
            name: "Relay".into(),
            base_url: "https://relay.test/v1".into(),
            api_key: "fictional".into(),
            context: "200k".into(),
            models: vec!["one".into(), "two".into()],
            ..Default::default()
        };
        cx.global_mut::<Config>().agent_providers = vec![provider.clone()];
        // A `/model` pick inside managed Pi becomes the saved default, the
        // same write a sidebar click makes.
        app.adopt_command_selection(&provider.id.to_string(), "two", cx);
        assert_eq!(cx.global::<Config>().agent_provider, Some(provider.id));
        assert_eq!(cx.global::<Config>().agent_model.as_deref(), Some("two"));
        // Unknown or malformed providers never poison the default.
        app.adopt_command_selection(&uuid::Uuid::new_v4().to_string(), "one", cx);
        app.adopt_command_selection("not-a-uuid", "one", cx);
        assert_eq!(cx.global::<Config>().agent_model.as_deref(), Some("two"));
    });
}

#[gpui::test]
fn effective_thinking_and_effort_commands_are_pane_scoped(cx: &mut gpui::TestAppContext) {
    let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let provider = AgentProvider {
        name: "Thinking fixture".into(),
        base_url: "http://127.0.0.1:1234/v1".into(),
        api_key: "fictional".into(),
        context: "200k".into(),
        models: vec!["model".into()],
        ..Default::default()
    };
    app.update(&mut vcx, |app, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.agent_providers = vec![provider.clone()];
        cfg.agent_effort = Some("max".into());
        runtime::publish_providers_at(cfg, dir).unwrap();
        for pane in [1, 2] {
            put(
                dir,
                &format!("instance-{pane}"),
                serde_json::json!({"v":3,"paneId":pane,"instanceId":format!("process-{pane}")}),
            );
            runtime::select_model_at(&provider, "model", pane, dir).unwrap();
            let mut ack = acknowledge(dir, pane);
            ack.thinking = Some(runtime::ThinkingAck {
                supported: vec!["off".into(), "minimal".into(), "high".into()],
                requested: "max".into(),
                effective: "minimal".into(),
                source: "template".into(),
                toggle_only: false,
                command_revision: None,
            });
            put(
                dir,
                &format!("ack-{pane}"),
                serde_json::to_value(ack).unwrap(),
            );
            app.model_route_states
                .insert(pane, runtime::read_state_at(pane, dir).unwrap());
        }
        assert_eq!(app.current_effort(cx).label, "Minimal");
        assert!(!app.effort_available("max", cx));
        assert!(app.effort_available("high", cx));
        put(
            dir,
            "providers.block",
            serde_json::json!({"v":3,"blocked":true}),
        );
        app.model_route_states
            .insert(1, runtime::read_state_at(1, dir).unwrap());
        assert!(runtime::read_instance_target_at(1, dir).unwrap().is_some());
        assert!(
            EFFORTS
                .iter()
                .all(|effort| !app.effort_available(effort.id, cx)),
            "live instance without a matching capability ACK must stay disabled"
        );
        std::fs::remove_file(dir.join("providers.block")).unwrap();
        app.model_route_states
            .insert(1, runtime::read_state_at(1, dir).unwrap());
        let target = app.model_instance_target_at(dir, cx).unwrap().unwrap();
        app.active = 1;
        app.save_effort_selection_at(&EFFORTS[3], Some(&target), dir, cx)
            .unwrap();
        let command: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("effort-1")).unwrap()).unwrap();
        assert_eq!(command["level"], "high");
        assert_eq!(command["instanceId"], "process-1");
        assert!(!dir.join("effort-2").exists());
        put(
            dir,
            "instance-1",
            serde_json::json!({"v":3,"paneId":1,"instanceId":"replacement"}),
        );
        let before = std::fs::read(dir.join("effort-1")).unwrap();
        assert!(
            app.save_effort_selection_at(&EFFORTS[1], Some(&target), dir, cx)
                .is_err()
        );
        assert_eq!(std::fs::read(dir.join("effort-1")).unwrap(), before);
    });
}

#[gpui::test]
fn two_windows_three_panes_keep_routes_and_reject_stale_ack(cx: &mut gpui::TestAppContext) {
    let (left, mut left_cx, _left_streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
    let (right, mut right_cx) = crate::ui::app::test_window::harness(cx);
    let _right_stream = right.update_in(&mut right_cx, |app, window, cx| {
        let (view, stream) = crate::terminal::view::quiet_test_pane(3, window, cx);
        app.tabs
            .push(crate::ui::app::Tab::new(crate::ui::pane::Pane::leaf(
                crate::ui::pane::PaneSlot::Ready(view),
            )));
        app.active = 0;
        stream
    });
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let provider = AgentProvider {
        name: "Loopback fixture".into(),
        base_url: "http://127.0.0.1:1234/v1".into(),
        api_key: "fictional-key".into(),
        context: "200k".into(),
        models: vec!["a".into(), "b".into(), "c".into(), "new-a".into()],
        ..Default::default()
    };
    left.update(&mut left_cx, |_, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.agent_providers = vec![provider.clone()];
        cfg.agent_provider = Some(provider.id);
        cfg.agent_model = Some("a".into());
        cfg.try_save().unwrap();
        runtime::publish_providers_at(cfg, dir).unwrap();
    });
    let unrelated = AgentProvider {
        id: uuid::Uuid::new_v4(),
        name: "Unrelated fixture".into(),
        ..provider.clone()
    };
    for (pane, model) in [(1, "a"), (2, "b"), (3, "c")] {
        put(
            dir,
            &format!("instance-{pane}"),
            serde_json::json!({
                "v": 3, "paneId": pane, "instanceId": format!("process-{pane}"),
            }),
        );
        runtime::select_model_at(&provider, model, pane, dir).unwrap();
        acknowledge(dir, pane);
    }
    left.update(&mut left_cx, |app, cx| {
        for pane in [1, 2] {
            app.model_route_states
                .insert(pane, runtime::read_state_at(pane, dir).unwrap());
        }
        assert_eq!(app.current_model(cx).as_deref(), Some("a"));
    });
    right.update(&mut right_cx, |app, cx| {
        app.model_route_states
            .insert(3, runtime::read_state_at(3, dir).unwrap());
        assert_eq!(app.current_model(cx).as_deref(), Some("c"));
    });
    let b_before = std::fs::read(dir.join("model-2")).unwrap();
    let c_before = std::fs::read(dir.join("model-3")).unwrap();
    left.update(&mut left_cx, |app, cx| {
        let target = app.model_instance_target_at(dir, cx).unwrap().unwrap();
        app.active = 1; // focus moved after the click captured A
        assert!(
            app.save_model_selection_at(provider.id, "new-a", Some(&target), dir, cx)
                .unwrap()
        );
        assert_eq!(app.current_model(cx).as_deref(), Some("b"));
        assert_eq!(cx.global::<Config>().agent_model.as_deref(), Some("new-a"));
        app.active = 0;
        assert_eq!(app.current_model(cx).as_deref(), Some("new-a"));
        let rows = app.provider_rows(cx);
        let (row, model) = app
            .current_route(&rows, cx)
            .expect("a written selection marks the menu before its ACK");
        assert_eq!(row.id, provider.id);
        assert_eq!(model, "new-a");
    });
    right.update(&mut right_cx, |app, cx| {
        assert_eq!(app.current_model(cx).as_deref(), Some("c"))
    });
    assert_eq!(std::fs::read(dir.join("model-2")).unwrap(), b_before);
    assert_eq!(std::fs::read(dir.join("model-3")).unwrap(), c_before);
    assert!(
        matches!(
            runtime::read_state_at(1, dir).unwrap(),
            RouteState::Waiting(_)
        ),
        "old selection ACK rejected"
    );
    let current = acknowledge(dir, 1);
    let mut stale_instance = current.clone();
    stale_instance.instance_id = "previous-process".into();
    put(dir, "ack-1", serde_json::to_value(stale_instance).unwrap());
    assert!(matches!(
        runtime::read_state_at(1, dir).unwrap(),
        RouteState::Waiting(_)
    ));
    put(dir, "ack-1", serde_json::to_value(&current).unwrap());

    // A different provider's edit must not invalidate these route ACKs.
    left.update(&mut left_cx, |_, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.agent_providers.push(unrelated);
        runtime::publish_providers_at(cfg, dir).unwrap();
        cfg.agent_providers[1].base_url = "http://127.0.0.1:9876/v1".into();
        cfg.try_save().unwrap();
        runtime::publish_providers_at(cfg, dir).unwrap();
    });
    for pane in [1, 2, 3] {
        assert!(matches!(
            runtime::read_state_at(pane, dir).unwrap(),
            RouteState::Confirmed(_, _)
        ));
    }

    // Same UUID/IDs, changed connection: every user waits for the new config
    // revision, while each pane's chosen model and selection remain intact.
    let a_before = std::fs::read(dir.join("model-1")).unwrap();
    left.update(&mut left_cx, |_, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.agent_providers[0].api_key = "fictional-updated-key".into();
        cfg.agent_providers[0].base_url = "http://127.0.0.1:5678/v1".into();
        cfg.try_save().unwrap();
        runtime::publish_providers_at(cfg, dir).unwrap();
    });
    for pane in [1, 2, 3] {
        assert!(
            matches!(
                runtime::read_state_at(pane, dir).unwrap(),
                RouteState::Waiting(_)
            ),
            "old config ACK rejected"
        );
    }
    left.update(&mut left_cx, |app, cx| {
        for pane in [1, 2] {
            app.model_route_states
                .insert(pane, runtime::read_state_at(pane, dir).unwrap());
        }
        assert_eq!(app.current_model(cx).as_deref(), Some("new-a"));
        app.active = 1;
        assert_eq!(app.current_model(cx).as_deref(), Some("b"));
    });
    right.update(&mut right_cx, |app, cx| {
        app.model_route_states
            .insert(3, runtime::read_state_at(3, dir).unwrap());
        assert_eq!(app.current_model(cx).as_deref(), Some("c"));
    });
    assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), a_before);
    assert_eq!(std::fs::read(dir.join("model-2")).unwrap(), b_before);
    assert_eq!(std::fs::read(dir.join("model-3")).unwrap(), c_before);
    for pane in [1, 2, 3] {
        let mut ack = acknowledge(dir, pane);
        ack.status = "sent".into();
        put(
            dir,
            &format!("sent-{pane}"),
            serde_json::to_value(&ack).unwrap(),
        );
        assert!(
            matches!(runtime::read_state_at(pane, dir).unwrap(), RouteState::Confirmed(_, ack) if ack.status == "adopted")
        );
        // Historical send receipts no longer influence route adoption.
        ack.status = "adopted".into();
        put(
            dir,
            &format!("ack-{pane}"),
            serde_json::to_value(&ack).unwrap(),
        );
        std::fs::write(dir.join(format!("sent-{pane}")), b"not valid json").unwrap();
        assert!(
            matches!(runtime::read_state_at(pane, dir).unwrap(), RouteState::Confirmed(_, ack) if ack.status == "adopted")
        );
    }
    put(
        dir,
        "providers.block",
        serde_json::json!({"v": 3, "blocked": true}),
    );
    assert_eq!(
        runtime::read_state_at(1, dir).unwrap(),
        RouteState::Unavailable
    );
}

#[gpui::test]
fn unavailable_current_route_can_switch_provider_without_changing_other_panes(
    cx: &mut gpui::TestAppContext,
) {
    let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let current = AgentProvider {
        name: "Current fixture".into(),
        base_url: "http://127.0.0.1:1234/v1".into(),
        api_key: "fictional-key".into(),
        context: "200k".into(),
        models: vec!["current".into()],
        ..Default::default()
    };
    let available = AgentProvider {
        id: uuid::Uuid::new_v4(),
        name: "Available fixture".into(),
        models: vec!["available".into()],
        ..current.clone()
    };
    for pane in [1, 2] {
        put(
            dir,
            &format!("instance-{pane}"),
            serde_json::json!({"v": 3, "paneId": pane, "instanceId": format!("process-{pane}")}),
        );
    }
    for failure in ["disabled", "deleted", "barrier", "bad-config"] {
        app.update(&mut vcx, |app, cx| {
            app.active = 0;
            let cfg = cx.global_mut::<Config>();
            cfg.agent_providers = vec![current.clone(), available.clone()];
            cfg.agent_provider = Some(current.id);
            cfg.agent_model = Some("current".into());
            cfg.try_save().unwrap();
            runtime::publish_providers_at(cfg, dir).unwrap();
            runtime::select_model_at(&current, "current", 1, dir).unwrap();
            runtime::select_model_at(&available, "available", 2, dir).unwrap();
            acknowledge(dir, 1);
            acknowledge(dir, 2);
            match failure {
                "disabled" => cfg.agent_providers[0].enabled = false,
                "deleted" => {
                    cfg.agent_providers.remove(0);
                }
                _ => {}
            }
            cfg.try_save().unwrap();
            runtime::publish_providers_at(cfg, dir).unwrap();
            match failure {
                "barrier" => tty7_core::core::managed_pi::begin_provider_update(dir).unwrap(),
                "bad-config" => {
                    std::fs::write(dir.join("providers.json"), b"invalid").unwrap();
                }
                _ => {}
            }
            let state = runtime::read_state_at(1, dir).unwrap_or(RouteState::Unavailable);
            assert_eq!(state, RouteState::Unavailable, "{failure}");
            app.model_route_states.insert(1, state);
            assert!(app.managed_model_target(1).is_none());
            let target = app.model_instance_target_at(dir, cx).unwrap().unwrap();
            assert_eq!(target.pane_id, 1);
            assert_eq!(target.instance_id.as_deref(), Some("process-1"));
            let other_selection = std::fs::read(dir.join("model-2")).unwrap();
            let other_ack = std::fs::read(dir.join("ack-2")).unwrap();
            app.active = 1; // transport must use the click's pane, not current focus
            if failure == "barrier" {
                let before = std::fs::read(dir.join("model-1")).unwrap();
                assert!(
                    app.save_model_selection_at(available.id, "available", Some(&target), dir, cx)
                        .is_err()
                );
                assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), before);
                assert!(
                    dir.join("providers.block").exists(),
                    "a click cannot steal a publication barrier"
                );
                tty7_core::core::managed_pi::cancel_provider_update(dir).unwrap();
            }
            assert!(
                app.save_model_selection_at(available.id, "available", Some(&target), dir, cx)
                    .unwrap()
            );
            assert_eq!(std::fs::read(dir.join("model-2")).unwrap(), other_selection);
            assert_eq!(std::fs::read(dir.join("ack-2")).unwrap(), other_ack);
            if failure != "bad-config" {
                assert!(matches!(
                    runtime::read_state_at(2, dir).unwrap(),
                    RouteState::Confirmed(_, _)
                ));
            }
            app.active = 0;
            assert_eq!(app.current_model(cx).as_deref(), Some("available"));
            assert!(matches!(
                app.model_route_states.get(&1),
                Some(RouteState::Waiting(_))
            ));
            let ack = acknowledge(dir, 1);
            assert_eq!(ack.provider_uuid, available.id.to_string());
            app.model_route_states
                .insert(1, runtime::read_state_at(1, dir).unwrap());
            assert_eq!(
                app.current_route(&app.provider_rows(cx), cx).unwrap().0.id,
                available.id
            );
        });
    }
}

#[gpui::test]
fn captured_instance_rejects_exit_and_replacement_even_with_selection_alias(
    cx: &mut gpui::TestAppContext,
) {
    let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let provider = AgentProvider {
        name: "Fixture".into(),
        base_url: "http://127.0.0.1:1234/v1".into(),
        api_key: "fictional".into(),
        context: "200k".into(),
        models: vec!["before".into(), "after".into()],
        ..Default::default()
    };
    app.update(&mut vcx, |app, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.agent_providers = vec![provider.clone()];
        cfg.agent_provider = Some(provider.id);
        cfg.agent_model = Some("before".into());
        cfg.try_save().unwrap();
        runtime::publish_providers_at(cfg, dir).unwrap();
        for pane in [1, 2] {
            put(dir, &format!("instance-{pane}"), serde_json::json!({
                "v": 3, "paneId": pane, "instanceId": format!("process-{pane}"),
            }));
            runtime::select_model_at(&provider, "before", pane, dir).unwrap();
            acknowledge(dir, pane);
            app.model_route_states.insert(pane, runtime::read_state_at(pane, dir).unwrap());
        }
        let target = app.model_instance_target_at(dir, cx).unwrap().unwrap();
        let before = std::fs::read(dir.join("model-1")).unwrap();
        let other = std::fs::read(dir.join("model-2")).unwrap();
        put(dir, "instance-1", serde_json::json!({
            "v": 3, "paneId": 1, "instanceId": "replacement", "selectionInstanceId": "process-1",
        }));
        assert!(matches!(runtime::read_state_at(1, dir).unwrap(), RouteState::Waiting(_)), "restart alias preserves the old selection, but not its ACK");
        app.active = 1;
        assert!(app.save_model_selection_at(provider.id, "after", Some(&target), dir, cx).is_err());
        assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), before);
        assert_eq!(std::fs::read(dir.join("model-2")).unwrap(), other);
        std::fs::remove_file(dir.join("instance-1")).unwrap();
        assert!(app.save_model_selection_at(provider.id, "after", Some(&target), dir, cx).is_err());
        assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), before);
        assert_eq!(std::fs::read(dir.join("model-2")).unwrap(), other);
        app.active = 0;
        assert!(app.model_instance_target_at(dir, cx).unwrap().unwrap().instance_id.is_none());
    });
}

#[gpui::test]
fn shell_selection_replaces_preseeded_startup_model_on_captured_pane(
    cx: &mut gpui::TestAppContext,
) {
    let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let provider = AgentProvider {
        name: "Startup fixture".into(),
        base_url: "http://127.0.0.1:1234/v1".into(),
        api_key: "fictional".into(),
        context: "200k".into(),
        models: vec!["a".into(), "b".into()],
        ..Default::default()
    };
    app.update(&mut vcx, |app, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.agent_providers = vec![provider.clone()];
        cfg.agent_provider = Some(provider.id);
        cfg.agent_model = Some("a".into());
        cfg.try_save().unwrap();
        runtime::publish_providers_at(cfg, dir).unwrap();
        for pane in [1, 2] {
            runtime::select_model_at(&provider, "a", pane, dir).unwrap();
        }
        let other = std::fs::read(dir.join("model-2")).unwrap();
        let target = app.model_instance_target_at(dir, cx).unwrap().unwrap();
        assert_eq!(target.pane_id, 1);
        assert!(
            target.instance_id.is_none(),
            "ordinary shell has a startup target"
        );
        app.active = 1;
        assert!(
            app.save_model_selection_at(provider.id, "b", Some(&target), dir, cx)
                .unwrap()
        );
        let selection: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("model-1")).unwrap()).unwrap();
        assert_eq!(
            selection["id"], "b",
            "first Pi launch reads B, not daemon-preseeded A"
        );
        assert!(selection.get("instanceId").is_none());
        // A successful shell selection must stay visible before Pi starts,
        // including after the background route watcher samples the pane.
        app.active = 0;
        assert_eq!(app.current_model(cx).as_deref(), Some("b"));
        app.model_route_states
            .insert(1, runtime::read_state_at(1, dir).unwrap());
        assert_eq!(app.current_model(cx).as_deref(), Some("b"));
        let rows = app.provider_rows(cx);
        let route = app.current_route(&rows, cx).unwrap();
        assert_eq!(route.0.id, provider.id);
        assert_eq!(route.1, "b");
        assert_eq!(app.current_mark(cx), provider.mark());
        assert_eq!(app.current_icon(cx), Some(provider.icon.clone()));
        assert!(app.effort_available("high", cx));
        app.active = 1;
        app.model_route_states
            .insert(2, runtime::read_state_at(2, dir).unwrap());
        assert_eq!(app.current_model(cx).as_deref(), Some("a"));
        assert_eq!(std::fs::read(dir.join("model-2")).unwrap(), other);
        assert!(!dir.join("selection-block-1").exists());
        // A captured shell must never turn into a click for an instance
        // started after capture, nor release that new instance's barrier.
        put(
            dir,
            "instance-1",
            serde_json::json!({"v": 3, "paneId": 1, "instanceId": "new-process"}),
        );
        put(
            dir,
            "selection-block-1",
            serde_json::json!({"selectionRevision": "new-process-barrier"}),
        );
        let before = std::fs::read(dir.join("model-1")).unwrap();
        let barrier = std::fs::read(dir.join("selection-block-1")).unwrap();
        assert!(
            app.save_model_selection_at(provider.id, "a", Some(&target), dir, cx)
                .is_err()
        );
        assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), before);
        assert_eq!(
            std::fs::read(dir.join("selection-block-1")).unwrap(),
            barrier
        );
    });
}

#[gpui::test]
fn failed_selection_write_keeps_old_file_blocked_until_retry(cx: &mut gpui::TestAppContext) {
    let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 2);
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let provider = AgentProvider {
        name: "Failure fixture".into(),
        base_url: "http://127.0.0.1:1234/v1".into(),
        api_key: "fictional".into(),
        context: "200k".into(),
        models: vec!["a".into(), "b".into()],
        ..Default::default()
    };
    app.update(&mut vcx, |app, cx| {
        let cfg = cx.global_mut::<Config>();
        cfg.agent_providers = vec![provider.clone()];
        cfg.agent_provider = Some(provider.id);
        cfg.agent_model = Some("a".into());
        cfg.try_save().unwrap();
        runtime::publish_providers_at(cfg, dir).unwrap();
        for pane in [1, 2] {
            put(
                dir,
                &format!("instance-{pane}"),
                serde_json::json!({
                    "v": 3, "paneId": pane, "instanceId": format!("process-{pane}"),
                }),
            );
            runtime::select_model_at(&provider, "a", pane, dir).unwrap();
            acknowledge(dir, pane);
        }
        let target = app.model_instance_target_at(dir, cx).unwrap().unwrap();
        let old = std::fs::read(dir.join("model-1")).unwrap();
        let other = std::fs::read(dir.join("model-2")).unwrap();
        // Real filesystem failure at atomic-write open, retaining a valid old
        // model file. No mocked runtime result or user configuration involved.
        let obstruction = dir.join(format!(".model-1.tmp.{}", std::process::id()));
        std::fs::create_dir(&obstruction).unwrap();
        assert!(
            app.save_model_selection_at(provider.id, "b", Some(&target), dir, cx)
                .is_err()
        );
        assert_eq!(cx.global::<Config>().agent_model.as_deref(), Some("b"));
        assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), old);
        assert!(dir.join("selection-block-1").exists());
        assert!(!dir.join("instance-guard-1").exists());
        assert_eq!(
            runtime::read_state_at(1, dir).unwrap(),
            RouteState::Unavailable
        );
        assert!(matches!(
            runtime::read_state_at(2, dir).unwrap(),
            RouteState::Confirmed(_, _)
        ));
        std::fs::remove_dir(obstruction).unwrap();
        assert!(
            app.save_model_selection_at(provider.id, "b", Some(&target), dir, cx)
                .unwrap()
        );
        assert!(!dir.join("selection-block-1").exists());
        assert!(matches!(
            runtime::read_state_at(1, dir).unwrap(),
            RouteState::Waiting(_)
        ));
        assert_eq!(std::fs::read(dir.join("model-2")).unwrap(), other);

        // Barrier creation itself fails: neither persistent default nor model
        // selection may commit, and the previous file remains complete.
        let before = std::fs::read(dir.join("model-1")).unwrap();
        let obstruction = dir.join(format!(".selection-block-1.tmp.{}", std::process::id()));
        std::fs::create_dir(&obstruction).unwrap();
        assert!(
            app.save_model_selection_at(provider.id, "a", Some(&target), dir, cx)
                .is_err()
        );
        assert_eq!(cx.global::<Config>().agent_model.as_deref(), Some("b"));
        assert_eq!(std::fs::read(dir.join("model-1")).unwrap(), before);
        assert!(!dir.join("instance-guard-1").exists());
    });
}

#[gpui::test]
fn running_pane_without_live_model_never_shows_future_default(cx: &mut gpui::TestAppContext) {
    let (app, mut vcx, _stream) = crate::ui::app::test_window::harness_with_pane(cx);
    app.update(&mut vcx, |app, cx| {
        let provider = AgentProvider {
            base_url: "https://fixture.test/v1".into(),
            api_key: "fictional".into(),
            context: "200k".into(),
            models: vec!["future".into()],
            ..Default::default()
        };
        let cfg = cx.global_mut::<Config>();
        cfg.agent_provider = Some(provider.id);
        cfg.agent_model = Some("future".into());
        cfg.agent_providers = vec![provider];
        assert_eq!(app.current_model(cx), None);
        assert!(app.current_route(&app.provider_rows(cx), cx).is_none());
    });
}

fn native_state(
    provider_pi_id: &str,
    id: &str,
    sequence: u64,
    command_id: Option<&str>,
    status: &str,
) -> tty7_core::core::client_control::ClientState {
    tty7_core::core::client_control::ClientState {
        v: 1,
        kind: "pi".into(),
        source: "native".into(),
        pane_id: 1,
        instance_id: "native-instance".into(),
        pid: std::process::id(),
        sequence,
        updated_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64,
        capabilities: vec!["select-model".into()],
        actual: tty7_core::core::client_control::ClientSelection {
            provider: provider_pi_id.into(),
            id: id.into(),
            thinking: "off".into(),
        },
        busy: false,
        status: status.into(),
        command_id: command_id.map(str::to_owned),
        error: None,
    }
}

fn put_native_pane(
    directory: &std::path::Path,
    pane: u64,
    state: &tty7_core::core::client_control::ClientState,
) {
    put(
        directory,
        &format!("client-state-{pane}"),
        serde_json::to_value(state).unwrap(),
    );
    put(
        directory,
        &format!("client-owner-{pane}"),
        serde_json::json!({
            "v": 1, "paneId": pane, "instanceId": state.instance_id,
            "pid": state.pid, "active": true,
        }),
    );
}

#[gpui::test]
fn a_native_click_shows_the_pick_before_pi_reports_it(cx: &mut gpui::TestAppContext) {
    let (app, mut vcx, _streams) = crate::ui::app::test_window::harness_with_tabs(cx, 1);
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path();
    let provider = AgentProvider {
        name: "Native fixture".into(),
        base_url: "http://127.0.0.1:1234/v1".into(),
        api_key: "fictional".into(),
        context: "200k".into(),
        models: vec!["a".into(), "b".into()],
        ..Default::default()
    };
    app.update(&mut vcx, |app, cx| {
        cx.global_mut::<Config>().agent_providers = vec![provider.clone()];
        let pi_id = provider.pi_provider_id();
        let old = native_state(&pi_id, "a", 4, None, "observed");
        put_native_pane(dir, 1, &old);
        app.model_route_states.insert(1, RouteState::Native(old));
        assert_eq!(app.current_model(cx).as_deref(), Some("a"));

        let target = app.model_instance_target_at(dir, cx).unwrap().unwrap();
        assert!(target.native.is_some());
        assert!(
            app.save_model_selection_at(provider.id, "b", Some(&target), dir, cx)
                .unwrap()
        );
        // The pane still reports `a`, but the footer already shows the click:
        // no waiting for Pi to make the switch before the sidebar moves.
        assert_eq!(app.current_model(cx).as_deref(), Some("b"));
        let rows = app.provider_rows(cx);
        let (row, model) = app
            .current_route(&rows, cx)
            .expect("the picked row is marked immediately");
        assert_eq!(row.id, provider.id);
        assert_eq!(model, "b");
        let command: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("client-command-1")).unwrap()).unwrap();
        assert_eq!(command["id"], "b");

        // Pi reports the adoption: the optimistic layer now yields to it.
        let adopted = native_state(&pi_id, "b", 5, command["commandId"].as_str(), "adopted");
        put_native_pane(dir, 1, &adopted);
        app.model_route_states
            .insert(1, runtime::read_state_at(1, dir).unwrap());
        assert!(
            app.selection_intent(cx)
                .expect("intent is still pending")
                .settled(app.model_route_states.get(&1)),
            "an adopted matching state settles the intent"
        );
    });
}

#[test]
fn a_native_intent_yields_to_waiting_adoption_errors_and_native_switches() {
    let intent = SelectionIntent {
        provider_uuid: uuid::Uuid::new_v4(),
        provider_pi_id: "tty7-fixture".into(),
        model: "b".into(),
        command_id: Some("cmd".into()),
        base_sequence: Some(4),
        external_agent: false,
        requested_effort: None,
        at: std::time::Instant::now(),
    };
    // The bridge has seen the command but is still applying it.
    assert!(!intent.settled(Some(&RouteState::Native(native_state(
        "tty7-fixture",
        "a",
        5,
        Some("cmd"),
        "waiting",
    )))));
    // A heartbeat (same sequence) must not clear the optimistic pick.
    assert!(!intent.settled(Some(&RouteState::Native(native_state(
        "tty7-fixture",
        "a",
        4,
        None,
        "observed",
    )))));
    // Adoption, failure, and Pi choosing something else all yield.
    assert!(intent.settled(Some(&RouteState::Native(native_state(
        "tty7-fixture",
        "b",
        6,
        Some("cmd"),
        "adopted",
    )))));
    assert!(intent.settled(Some(&RouteState::Native(native_state(
        "tty7-fixture",
        "a",
        6,
        Some("cmd"),
        "superseded",
    )))));
    assert!(intent.settled(Some(&RouteState::Native(native_state(
        "tty7-fixture",
        "c",
        6,
        None,
        "observed",
    )))));
}
