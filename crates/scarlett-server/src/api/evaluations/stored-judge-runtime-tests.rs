use super::*;

fn configured_judge(pairs: &[(&str, &str)]) -> StoredJudgeConfig {
    StoredJudgeConfig::from_launch(|name| {
        pairs
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    })
}

#[test]
fn stored_judge_model_requires_supported_native_provider_identity() {
    let definition = |model| Definition {
        organization_id: "org-1".to_owned(),
        project_id: "project-a".to_owned(),
        id: "judge".to_owned(),
        version_id: "judge-v1".to_owned(),
        name: "Judge".to_owned(),
        description: None,
        scorer_type: "llm-judge".to_owned(),
        model,
        instructions: "Judge the result".to_owned(),
        score_range: None,
        default_sampling: None,
    };
    assert_eq!(
        definition(json!({"provider":"openai","name":"fixture-judge"})).model(),
        Some("fixture-judge")
    );
    assert!(
        definition(json!({
            "provider":"scarlett",
            "name":"openai/fixture-judge"
        }))
        .model()
        .is_none()
    );
    assert!(
        definition(json!({
            "provider":"anthropic",
            "name":"fixture-judge"
        }))
        .model()
        .is_none()
    );
    assert!(
        definition(json!({
            "provider":"openai",
            "name":"anthropic/fixture-judge"
        }))
        .model()
        .is_none()
    );
}

#[test]
fn native_runtime_requires_explicit_opt_in_and_complete_judge_settings() {
    let runtime = "SCARLETT_STORED_JUDGE_RUNTIME";
    let url = "SCARLETT_STORED_JUDGE_URL";
    let key = "SCARLETT_STORED_JUDGE_KEY";
    assert!(!configured_judge(&[]).enabled());
    assert!(
        !configured_judge(&[
            ("SCARLETT_STORED_JUDGE_RUNTIME", "on"),
            ("SCARLETT_GATEWAY_URL", "https://gateway.example"),
            ("SCARLETT_GATEWAY_API_KEY", "fixture")
        ])
        .enabled(),
        "Scarlett settings cannot enable native judge calls"
    );
    assert!(!configured_judge(&[(url, "http://127.0.0.1:1/v1"), (key, "fixture")]).enabled());
    let without_url = configured_judge(&[(runtime, "on"), (key, "fixture")]);
    let without_key = configured_judge(&[(runtime, "on"), (url, "http://127.0.0.1:1/v1")]);
    assert!(!without_url.enabled() && !without_key.enabled());
    assert!(
        configured_judge(&[
            (runtime, "on"),
            (url, "http://127.0.0.1:1/v1"),
            (key, "fixture")
        ])
        .enabled()
    );
    assert!(
        configured_judge(&[
            (runtime, "on"),
            (url, "http://127.0.0.1:1/v1  "),
            (key, "fixture")
        ])
        .enabled(),
        "surrounding endpoint whitespace is trimmed"
    );
    assert!(
        !configured_judge(&[
            (runtime, "on"),
            (url, "http://127.0.0.1:1/v1"),
            (key, " fixture ")
        ])
        .enabled(),
        "invalid key whitespace must disable native judging"
    );
}

#[test]
fn gateway_endpoint_has_one_version_segment_and_rejects_unsafe_bases() {
    for base in [
        "https://gateway.example/prefix",
        "https://gateway.example/prefix/v1/",
    ] {
        assert_eq!(
            completion_endpoint(base).unwrap().as_str(),
            "https://gateway.example/prefix/v1/chat/completions"
        );
    }
    for base in [
        "http://example.com/v1",
        "https://x@host/v1",
        "https://host/v1?q=1",
        "https://host/#fragment",
        "https://host/v1/v1",
        "https://host/v1/chat/completions",
    ] {
        assert!(completion_endpoint(base).is_none(), "{base}");
    }
}

#[test]
fn judge_prompt_enforces_its_own_encoded_byte_limit() {
    let input = |size| "a".repeat(size);
    let framing = "Input: \"\"\nOutput: []".len();
    assert_eq!(
        scoring_prompt(&input(MAX_PROMPT_BYTES - framing), &[] as &[Value])
            .unwrap()
            .len(),
        MAX_PROMPT_BYTES
    );
    assert!(scoring_prompt(&input(MAX_PROMPT_BYTES - framing + 1), &[] as &[Value]).is_err());
}

#[test]
fn sampling_uses_a_stable_run_key_and_skips_unsupported_mechanisms() {
    let ratio = |rate| json!({"type":"ratio", "rate":rate});
    assert!(sampled(None, None, "abc"));
    assert!(!sampled(None, Some(&ratio(0.0)), "abc"));
    assert!(!sampled(None, Some(&ratio(0.5)), "abc"));
    assert!(sampled(None, Some(&ratio(0.75)), "abc"));
    assert!(sampled(Some(&ratio(1.0)), Some(&ratio(0.0)), "abc"));
    assert!(!sampled(Some(&ratio(0.0)), Some(&ratio(1.0)), "abc"));
    assert!(!sampled(Some(&ratio(2.0)), None, "abc"));
    assert!(!sampled(Some(&json!({"type":"unknown"})), None, "abc"));
    assert!(scorer_reference(&json!({"scorer":"canonical", "filter": {}})).is_none());
}

#[test]
fn judge_cache_key_is_deterministic_bounded_and_sensitive_to_rubric() {
    let key_a = judge_cache_key(
        "judge-1",
        "Score accuracy.",
        "org-1",
        "project-a",
        (0.0, 1.0),
    );
    let key_b = judge_cache_key(
        "judge-1",
        "Score accuracy.",
        "org-1",
        "project-a",
        (0.0, 1.0),
    );
    let different_id = judge_cache_key(
        "judge-2",
        "Score accuracy.",
        "org-1",
        "project-a",
        (0.0, 1.0),
    );
    let different_rubric = judge_cache_key(
        "judge-1",
        "Score clarity.",
        "org-1",
        "project-a",
        (0.0, 1.0),
    );
    let different_range = judge_cache_key(
        "judge-1",
        "Score accuracy.",
        "org-1",
        "project-a",
        (0.0, 10.0),
    );
    let different_project = judge_cache_key(
        "judge-1",
        "Score accuracy.",
        "org-1",
        "project-b",
        (0.0, 1.0),
    );
    let different_org = judge_cache_key(
        "judge-1",
        "Score accuracy.",
        "org-2",
        "project-a",
        (0.0, 1.0),
    );

    assert_eq!(key_a, key_b);
    assert_ne!(key_a, different_id);
    assert_ne!(key_a, different_rubric);
    assert_ne!(key_a, different_range);
    assert_ne!(key_a, different_project);
    assert_ne!(key_a, different_org);
    assert!(key_a.starts_with("judge-"));
    assert!(key_a.len() <= 64);
    assert!(
        key_a
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    );
}

#[test]
fn judge_request_uses_rig_core_schema_cache_key_and_retention() {
    let (body, cache_key) = build_judge_request(
        "gpt-5.4",
        "judge-1",
        "Judge the answer.",
        "Input: hi\nOutput: hello",
        "org-1",
        "project-a",
        (0.0, 1.0),
    )
    .unwrap();
    assert_eq!(body["model"], "gpt-5.4");
    assert_eq!(body["max_completion_tokens"], 768);
    assert!(body.get("max_tokens").is_none());
    assert_eq!(body["prompt_cache_key"], cache_key);
    assert_eq!(body["prompt_cache_retention"], "24h");
    assert_eq!(body["messages"][0]["role"], "system");
    assert_eq!(
        body["messages"][0]["content"],
        "Judge the answer.\n\nReturn a score between 0 and 1, inclusive."
    );
    assert_eq!(body["messages"][1]["role"], "user");
    assert_eq!(body["messages"][1]["content"], "Input: hi\nOutput: hello");
    assert_eq!(
        body["response_format"],
        json!({
            "type": "json_schema",
            "json_schema": {
                "name": "judge",
                "strict": true,
                "schema": {
                    "type": "object",
                    "additionalProperties": false,
                    "required": ["score", "reason"],
                    "properties": {
                        "score": {"type": "number"},
                        "reason": {"type": "string"}
                    }
                }
            }
        })
    );

    let (chat_56, key_56) = build_judge_request(
        "gpt-5.6",
        "judge-1",
        "Judge the answer.",
        "Input: hi\nOutput: hello",
        "org-1",
        "project-a",
        (0.0, 1.0),
    )
    .unwrap();
    assert_eq!(chat_56["prompt_cache_key"], key_56);
    assert!(chat_56.get("prompt_cache_options").is_none());
    assert!(chat_56.get("prompt_cache_retention").is_none());

    let (fixture_body, fixture_key) = build_judge_request(
        "fixture-judge",
        "judge-1",
        "Judge the answer.",
        "Input: hi\nOutput: hello",
        "org-1",
        "project-a",
        (0.0, 1.0),
    )
    .unwrap();
    assert_eq!(fixture_body["max_tokens"], 768);
    assert_eq!(fixture_body["prompt_cache_key"], fixture_key);
    assert!(fixture_body.get("prompt_cache_options").is_none());
    assert!(fixture_body.get("prompt_cache_retention").is_none());

    let (_, other_project_key) = build_judge_request(
        "fixture-judge",
        "judge-1",
        "Judge the answer.",
        "Input: hi\nOutput: hello",
        "org-1",
        "project-b",
        (0.0, 1.0),
    )
    .unwrap();
    assert_ne!(fixture_key, other_project_key);
}

#[test]
fn generated_score_identity_is_isolated_by_project() {
    let auth = RequestAuth {
        user_id: "user-1".to_owned(),
        org_id: "org-1".to_owned(),
        project_id: None,
    };
    let local = score_id(&auth, "project-a", "agent-1", "run-1", "judge-1");
    let repeated = score_id(&auth, "project-a", "agent-1", "run-1", "judge-1");
    let other_project = score_id(&auth, "project-b", "agent-1", "run-1", "judge-1");

    assert_eq!(local, repeated);
    assert_ne!(
        local, other_project,
        "an identical run in another project must not share score identity"
    );
    assert_eq!(local.len(), 36);
}

#[test]
fn tenancy_matches_requires_exact_org_and_project() {
    assert!(tenancy_matches("org-1", "project-a", "org-1", "project-a"));
    assert!(!tenancy_matches("org-1", "project-a", "org-2", "project-a"));
    assert!(!tenancy_matches("org-1", "project-a", "org-1", "project-b"));
    assert!(!tenancy_matches("org-1", "project-a", "org-1", ""));
    assert!(!tenancy_matches("org-1", "project-a", "org-2", "project-b"));
}
