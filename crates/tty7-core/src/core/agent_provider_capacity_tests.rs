use super::*;

fn connected() -> AgentProvider {
    AgentProvider {
        name: "Test relay".into(),
        base_url: "http://127.0.0.1:3000/v1".into(),
        api_key: "fictional-test-key".into(),
        context: "200k".into(),
        models: vec!["test-model".into()],
        ..Default::default()
    }
}

#[test]
fn old_provider_serde_defaults_and_curation_survive_round_trip() {
    for visible_models in [serde_json::Value::Null, serde_json::json!([])] {
        let old = serde_json::json!({
            "id": "12345678-1234-4234-8234-123456789abc",
            "name": "Legacy", "api_key": "fictional-legacy-key",
            "context": "  legacy unknown  ", "models": ["manual"],
            "visible_models": visible_models,
        });
        let provider: AgentProvider = serde_json::from_value(old.clone()).unwrap();
        assert!(provider.enabled);
        assert_eq!(provider.max_output, 64_000);
        assert_eq!(provider.compression_threshold, CompressionThreshold::Auto);
        let stored = serde_json::to_value(&provider).unwrap();
        for field in ["id", "api_key", "context", "models", "visible_models"] {
            assert_eq!(stored[field], old[field], "{field}");
        }
        assert_eq!(
            serde_json::from_value::<AgentProvider>(stored).unwrap(),
            provider
        );
    }
    let without_uuid: AgentProvider = serde_json::from_str(r#"{"name":"Oldest"}"#).unwrap();
    assert!(!without_uuid.id.is_nil());
    let saved = serde_json::to_string(&without_uuid).unwrap();
    assert_eq!(
        serde_json::from_str::<AgentProvider>(&saved).unwrap().id,
        without_uuid.id
    );
}

#[test]
fn threshold_serde_is_auto_or_an_integer_not_a_lossy_string() {
    for threshold in [
        CompressionThreshold::Auto,
        CompressionThreshold::Absolute(120_000),
    ] {
        let mut provider = connected();
        provider.enabled = false;
        provider.max_output = 16_000;
        provider.compression_threshold = threshold;
        let json = serde_json::to_string(&provider).unwrap();
        assert_eq!(
            serde_json::from_str::<AgentProvider>(&json).unwrap(),
            provider
        );
    }
    for bad in ["\"200k\"", "\"automatic\"", "1.5", "-1", "null", "true"] {
        assert!(
            serde_json::from_str::<CompressionThreshold>(bad).is_err(),
            "{bad}"
        );
    }
    assert_eq!(
        serde_json::to_string(&CompressionThreshold::Auto).unwrap(),
        "\"auto\""
    );
    assert_eq!(
        serde_json::to_string(&CompressionThreshold::Absolute(200_000)).unwrap(),
        "200000"
    );
}

#[test]
fn context_parser_accepts_complete_tokens_only() {
    for (text, tokens) in [
        ("200k", 200_000),
        (" 1M ", 1_000_000),
        ("128000", 128_000),
        ("001", 1),
        ("9007199254740991", MAX_SAFE_TOKEN_COUNT),
    ] {
        assert_eq!(parse_context_tokens(text), Some(tokens));
    }
    for text in [
        "",
        "0",
        "128k",
        "1.5m",
        "200000junk",
        "1e6",
        "-1",
        "+1",
        "1_000",
        "２０００００",
        "9007199254740992",
        "18446744073709551615",
        "18446744073709551616",
    ] {
        assert_eq!(parse_context_tokens(text), None, "{text}");
    }
}

#[test]
fn capacity_budget_resolves_auto_and_absolute_without_clamping() {
    let auto = validate_provider_capacity("200k", CompressionThreshold::Auto, 16_000).unwrap();
    assert_eq!(auto.compression_budget, 167_616);
    assert_eq!(auto.compression_threshold, 167_616);
    assert_eq!(auto.reserve_tokens, 32_384);
    let absolute =
        validate_provider_capacity("200k", CompressionThreshold::Absolute(120_000), 16_000)
            .unwrap();
    assert_eq!(absolute.compression_threshold, 120_000);
    assert_eq!(absolute.reserve_tokens, 80_000);
    for output in [0, 200_000, u64::MAX] {
        assert_eq!(
            validate_provider_capacity("200k", CompressionThreshold::Auto, output),
            Err(ProviderCapacityError::MaxOutputInvalid)
        );
    }
    assert_eq!(
        validate_provider_capacity("16385", CompressionThreshold::Auto, 1),
        Err(ProviderCapacityError::NoCompressionBudget)
    );
    assert_eq!(
        validate_provider_capacity("16386", CompressionThreshold::Auto, 1)
            .unwrap()
            .compression_threshold,
        1
    );
    for threshold in [0, 167_617, u64::MAX] {
        assert_eq!(
            validate_provider_capacity("200k", CompressionThreshold::Absolute(threshold), 16_000),
            Err(ProviderCapacityError::ThresholdInvalid)
        );
    }
    for context in [MAX_SAFE_TOKEN_COUNT + 1, u64::MAX] {
        assert_eq!(
            validate_provider_capacity(&context.to_string(), CompressionThreshold::Auto, 1),
            Err(ProviderCapacityError::ContextInvalid)
        );
    }
}

#[test]
fn safe_integer_capacity_boundary_is_exact_in_the_wire_payload() {
    let mut provider = connected();
    provider.context = MAX_SAFE_TOKEN_COUNT.to_string();
    provider.max_output = MAX_SAFE_TOKEN_COUNT - COMPRESSION_HEADROOM - 1;
    provider.compression_threshold = CompressionThreshold::Absolute(1);
    let capacity = provider.validate_activation().unwrap();
    assert_eq!(capacity.context_window, MAX_SAFE_TOKEN_COUNT);
    assert_eq!(capacity.max_output, MAX_SAFE_TOKEN_COUNT - 16_385);
    assert_eq!(capacity.compression_budget, 1);
    assert_eq!(capacity.reserve_tokens, MAX_SAFE_TOKEN_COUNT - 1);
    let payload: serde_json::Value =
        serde_json::from_str(&provider.pi_model_payload("test-model").unwrap()).unwrap();
    assert_eq!(
        payload["contextWindow"].as_u64(),
        Some(MAX_SAFE_TOKEN_COUNT)
    );
    assert_eq!(payload["maxOutput"].as_u64(), Some(capacity.max_output));
    assert_eq!(
        payload["reserveTokens"].as_u64(),
        Some(capacity.reserve_tokens)
    );
    provider.max_output = 1;
    provider.compression_threshold =
        CompressionThreshold::Absolute(MAX_SAFE_TOKEN_COUNT - COMPRESSION_HEADROOM - 1);
    let capacity = provider.validate_activation().unwrap();
    assert_eq!(
        capacity.compression_threshold,
        MAX_SAFE_TOKEN_COUNT - 16_385
    );
    assert_eq!(capacity.reserve_tokens, 16_385);
    let payload: serde_json::Value =
        serde_json::from_str(&provider.pi_model_payload("test-model").unwrap()).unwrap();
    assert_eq!(
        payload["compressionThreshold"].as_u64(),
        Some(capacity.compression_threshold)
    );
    assert_eq!(
        payload["compressionThresholdTokens"].as_u64(),
        Some(capacity.compression_threshold)
    );
    provider.compression_threshold = CompressionThreshold::Auto;
    assert_eq!(provider.capacity().unwrap(), capacity);
    for value in [MAX_SAFE_TOKEN_COUNT, MAX_SAFE_TOKEN_COUNT + 1, u64::MAX] {
        assert_eq!(
            validate_provider_capacity(&provider.context, CompressionThreshold::Auto, value),
            Err(ProviderCapacityError::MaxOutputInvalid),
            "output {value} exceeds the remaining budget even at the largest safe context"
        );
        assert_eq!(
            validate_provider_capacity(&provider.context, CompressionThreshold::Absolute(value), 1),
            Err(ProviderCapacityError::ThresholdInvalid),
            "threshold {value} exceeds the remaining budget even at the largest safe context"
        );
    }
}

#[test]
fn http_url_validation_uses_standard_host_and_port_parsing_at_every_gate() {
    let mut provider = connected();
    for url in [
        "https://host:abc/v1",
        "https://host:65536/v1",
        "https://[broken/v1",
        "https://%zz/v1",
        "https://:443/v1",
        "https:///v1",
        "https://",
        "ftp://host/v1",
        "https://user:password@host/v1",
        "https://@host/v1",
        "https://host/v1?secret=fictional",
        "https://host/v1?",
        "https://host/v1#fragment",
        "https://host/v1#",
        "https://host/v1/@path",
        "https://host/v1/white space",
        "https://host\\v1",
    ] {
        provider.base_url = url.into();
        assert_eq!(
            provider.validate_activation(),
            Err(ProviderFormError::BaseUrlNotHttp),
            "{url}"
        );
        assert!(!provider.routable(), "{url}");
        assert!(provider.pane_env().is_empty(), "{url}");
        assert!(provider.pi_model_payload("test-model").is_none(), "{url}");
        assert_eq!(
            ProviderDraft::of(&provider).validate_for_save(Some(&provider)),
            Err(ProviderFormError::BaseUrlNotHttp),
            "{url}"
        );
    }
    for url in [
        "https://host/v1",
        "http://127.0.0.1:3000/v1",
        "http://[::1]:3000/v1",
        "https://host:65535/api/paas/v4/",
        "https://host/v1/percent%20path",
    ] {
        provider.base_url = url.into();
        assert!(provider.validate_activation().is_ok(), "{url}");
        assert!(provider.routable(), "{url}");
        assert!(
            ProviderDraft::of(&provider)
                .validate_for_save(Some(&provider))
                .is_ok(),
            "{url}"
        );
    }
}

#[test]
fn oversized_legacy_capacity_survives_only_predecessor_checked_unrelated_saves() {
    for value in [MAX_SAFE_TOKEN_COUNT + 1, u64::MAX] {
        for field in ["context", "output", "threshold"] {
            let mut provider = connected();
            match field {
                "context" => provider.context = value.to_string(),
                "output" => provider.max_output = value,
                "threshold" => {
                    provider.compression_threshold = CompressionThreshold::Absolute(value)
                }
                _ => unreachable!(),
            }
            // Deserialize and serialize as u64, not f64: invalid old values
            // remain lossless storage data, never a managed route.
            let json = serde_json::to_string(&provider).unwrap();
            let stored: AgentProvider = serde_json::from_str(&json).unwrap();
            assert_eq!(stored, provider, "{field} {value}");
            assert!(provider.validate_activation().is_err());
            assert!(!provider.routable());
            assert!(provider.pane_env().is_empty());
            assert!(provider.pi_model_payload("test-model").is_none());
            for enabled in [true, false] {
                provider.enabled = enabled;
                let mut draft = ProviderDraft::of(&provider);
                draft.name = "Unrelated rename".into();
                let saved = draft.validate_for_save(Some(&provider)).unwrap();
                assert_eq!(saved.id, provider.id);
                assert_eq!(saved.context, provider.context);
                assert_eq!(saved.max_output, provider.max_output);
                assert_eq!(saved.compression_threshold, provider.compression_threshold);
                assert!(!saved.routable());
                assert!(draft.validate_for_save(None).is_err());
                let mut different_predecessor = provider.clone();
                different_predecessor.id = Uuid::new_v4();
                assert!(
                    draft
                        .validate_for_save(Some(&different_predecessor))
                        .is_err()
                );
                let mut new_draft = draft.clone();
                new_draft.id = None;
                assert!(new_draft.validate_for_save(None).is_err());
                let mut changed = draft.clone();
                let different_oversized = if value == u64::MAX {
                    value - 1
                } else {
                    value + 1
                };
                match field {
                    "context" => changed.context = different_oversized.to_string(),
                    "output" => changed.max_output = different_oversized,
                    "threshold" => {
                        changed.compression_threshold =
                            CompressionThreshold::Absolute(different_oversized)
                    }
                    _ => unreachable!(),
                }
                assert!(changed.validate_for_save(Some(&provider)).is_err());
                draft.context.push(' ');
                assert!(draft.validate_for_save(Some(&provider)).is_err());
            }
            let mut enabling = ProviderDraft::of(&provider);
            enabling.enabled = true;
            assert!(enabling.validate_for_save(Some(&provider)).is_err());
        }
    }
}

#[test]
fn activation_and_routing_reject_disabled_incomplete_or_invalid_capacity() {
    let mut provider = connected();
    assert!(provider.routable());
    assert!(provider.validate_activation().is_ok());
    provider.enabled = false;
    assert!(!provider.routable());
    assert!(provider.pane_env().is_empty());
    assert!(provider.pi_model_payload("test-model").is_none());
    provider.enabled = true;
    provider.max_output = 0;
    assert!(!provider.routable());
    provider.max_output = 64_000;
    provider.context = "unknown".into();
    assert!(!provider.routable());
    provider.context = "200k".into();
    provider.base_url = "not a URL".into();
    assert!(!provider.routable());
    provider.base_url = "http://127.0.0.1:3000/v1".into();
    provider.visible_models = Some(vec![]);
    assert_eq!(
        provider.validate_activation(),
        Err(ProviderFormError::ModelRequired)
    );
    let registration: serde_json::Value =
        serde_json::from_str(&provider.pi_model_payload("").unwrap()).unwrap();
    assert_eq!(registration["id"], "");
    assert_eq!(registration["providerUuid"], provider.id.to_string());
    assert_eq!(registration["maxTokens"], provider.max_output);
}

#[test]
fn settings_save_distinguishes_disabled_drafts_and_unchanged_legacy_values() {
    let mut provider = connected();
    provider.context = "  unknown old value  ".into();
    let mut draft = ProviderDraft::of(&provider);
    draft.name = "Renamed".into();
    let saved = draft.validate_for_save(Some(&provider)).unwrap();
    assert_eq!(saved.context, provider.context);
    assert_eq!(saved.id, provider.id);
    assert!(!saved.routable());
    assert!(saved.validate_activation().is_err());
    draft.max_output = 16_000;
    assert!(draft.validate_for_save(Some(&provider)).is_err());
    draft.max_output = provider.max_output;
    provider.enabled = false;
    assert!(
        draft.validate_for_save(Some(&provider)).is_err(),
        "enabling old invalid capacity is not an unrelated edit"
    );
    draft.enabled = false;
    draft.base_url.clear();
    draft.api_key.clear();
    assert!(draft.validate_for_save(Some(&provider)).is_ok());
    let new_disabled = ProviderDraft {
        name: "Unfinished".into(),
        enabled: false,
        context: String::new(),
        max_output: NEW_PROVIDER_MAX_OUTPUT,
        ..Default::default()
    };
    assert!(new_disabled.validate_for_save(None).is_ok());
    let new_enabled = ProviderDraft {
        enabled: true,
        ..new_disabled
    };
    assert!(new_enabled.validate_for_save(None).is_err());
    let connected_draft = ProviderDraft::of(&connected());
    assert!(connected_draft.validate_for_save(None).is_ok());
}

#[test]
fn builtin_seed_preserves_capacity_policy_and_existing_uuid() {
    for context in [" 128000 ", "  legacy unknown  ", "9007199254740992", ""] {
        for enabled in [true, false] {
            let mut provider = builtin("openai").unwrap().to_provider();
            provider.id = Uuid::new_v4();
            provider.context = context.into();
            provider.enabled = enabled;
            provider.max_output = 16_000;
            provider.compression_threshold = CompressionThreshold::Absolute(70_000);
            provider.api_key = "fictional-builtin-key".into();
            provider.models = vec!["manual-model".into()];
            provider.visible_models = Some(vec!["manual-model".into()]);
            let mut providers = vec![provider.clone()];
            for _ in 0..3 {
                seed_builtins(&mut providers);
                let seeded = providers
                    .iter()
                    .find(|entry| entry.id == provider.id)
                    .unwrap();
                assert_eq!(seeded, &provider, "context {context:?}, enabled {enabled}");
                assert_eq!(providers.len(), BUILTIN_PROVIDERS.len());
                if context == " 128000 " && enabled {
                    assert_eq!(
                        seeded.validate_activation().unwrap().context_window,
                        128_000
                    );
                    let payload: serde_json::Value =
                        serde_json::from_str(&seeded.pi_model_payload("manual-model").unwrap())
                            .unwrap();
                    assert_eq!(payload["contextWindow"], 128_000);
                } else {
                    assert!(seeded.validate_activation().is_err());
                    assert!(!seeded.routable());
                    assert!(seeded.pane_env().is_empty());
                    assert!(seeded.pi_model_payload("manual-model").is_none());
                }
            }
        }
    }
}
