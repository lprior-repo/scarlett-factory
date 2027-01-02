use std::fs;
use std::path::Path;

use scarlett_core::fleet::ModelTier;
use scarlett_runtime::fleet_config::{FleetConfig, FleetConfigError};
use scarlett_runtime::fleet_identity::{FleetIdentityError, FleetJobConfig, ProviderIdentity};
use serde_json::{Value, json};

fn route(provider: &str, model: &str, effort: Option<&str>) -> Value {
    let mut value = json!({"provider": provider, "model": model});
    if let Some(effort) = effort {
        value["effort"] = json!(effort);
    }
    value
}

fn unsupported(provider: &str, model: &str, effort: Option<&str>) -> FleetIdentityError {
    FleetIdentityError::UnsupportedIdentity {
        provider: provider.to_owned(),
        model: model.to_owned(),
        effort: effort.map(str::to_owned),
    }
}

fn operator_config(root: &Path, route: Value) -> Value {
    json!({
        "active": true,
        "policy": {
            "globalCap": 2,
            "solLowAutoRatio": 99,
            "budgets": {
                "builds": 2,
                "gpuSlots": 2,
                "memoryBytes": 4096,
                "diskBytes": 4096
            }
        },
        "lanes": [{
            "key": "identity-lane",
            "projectId": "project-exact",
            "projectName": "Exact Project",
            "projectPrefix": "prefix",
            "modelPrefix": "metadata-only",
            "repoId": "trusted-repo",
            "ownerId": "trusted-owner",
            "owner": "owner",
            "workspaceRoot": root,
            "checkout": root,
            "stateFile": root.join("state.json"),
            "gpuSlots": 1,
            "maxActive": 1,
            "maxParked": 1,
            "pressure": {
                "lowDiskBytes": 1,
                "lowMemoryBytes": 1,
                "sampleIntervalSecs": 1,
                "maxAgeSecs": 2
            },
            "routes": [route]
        }]
    })
}

fn load_config(root: &Path, path: &Path, route: Value) -> Result<FleetConfig, FleetConfigError> {
    fs::write(path, serde_json::to_vec(&operator_config(root, route))?)?;
    FleetConfig::load(path)
}

fn operator_route(provider: &str, model: &str, effort: Option<&str>) -> Value {
    let mut value = route(provider, model, effort);
    value["role"] = json!("implementer");
    value["resources"] = json!({
        "builds": 1,
        "gpuSlots": 1,
        "memoryBytes": 1024,
        "diskBytes": 1024
    });
    value
}

#[test]
fn loaded_operator_registry_resolves_exact_project_role_and_rejects_route_drift()
-> Result<(), Box<dyn std::error::Error>> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("workspace");
    fs::create_dir(&root)?;
    let config_path = temp.path().join("fleet.json");

    let config = load_config(
        &root,
        &config_path,
        operator_route("ai-deals", "auto", None),
    )?;
    let configured = config
        .configured_route_for_role("project-exact", "implementer")?
        .ok_or("exact project/role route missing")?;
    assert_eq!(configured.identity().provider(), "ai-deals");
    assert_eq!(configured.identity().model(), "auto");
    assert_eq!(configured.identity().effort(), None);
    assert_eq!(configured.model_tier(), ModelTier::Auto);
    assert_eq!(configured.role(), "implementer");
    assert!(
        config
            .configured_route_for_role("Project-exact", "implementer")?
            .is_none()
    );
    assert!(matches!(
        config.configured_route_for_role("project-exact", "reviewer"),
        Err(FleetConfigError::MissingRoute)
    ));

    for (provider, model, effort) in [
        ("AI-DEALS", "auto", None),
        ("ai-deals", "AUTO", None),
        ("surplus", "auto", None),
        ("ai-deals", "auto", Some("low")),
    ] {
        assert!(matches!(
            load_config(&root, &config_path, operator_route(provider, model, effort)),
            Err(FleetConfigError::Identity(
                FleetIdentityError::UnsupportedIdentity { .. }
            ))
        ));
    }

    let sol_config = load_config(
        &root,
        &config_path,
        operator_route("openai-codex", "gpt-6.2-sol", Some("low")),
    )?;
    let sol_route = sol_config
        .configured_route_for_role("project-exact", "implementer")?
        .ok_or("exact Sol route missing")?;
    assert_eq!(sol_route.identity().provider(), "openai-codex");
    assert_eq!(sol_route.identity().model(), "gpt-6.2-sol");
    assert_eq!(sol_route.identity().effort(), Some("low"));
    assert_eq!(sol_route.model_tier(), ModelTier::SolLow);

    for (provider, model, effort) in [
        ("OPENAI-CODEX", "gpt-6.2-sol", Some("low")),
        ("openai-codex", "GPT-6.2-SOL", Some("low")),
        ("openai-codex", "gpt-6.2-sol", Some("LOW")),
        ("openai-codex", "gpt-6.2-sol", Some("medium")),
        ("openai-codex", "gpt-6.2-sol", None),
    ] {
        assert!(matches!(
            load_config(&root, &config_path, operator_route(provider, model, effort)),
            Err(FleetConfigError::Identity(
                FleetIdentityError::UnsupportedIdentity { .. }
            ))
        ));
    }

    Ok(())
}

#[test]
fn route_registry_accepts_only_exact_case_sensitive_provider_model_pairs() {
    let cases = [
        (route("ai-deals", "auto", None), ModelTier::Auto),
        (
            route("openai-codex", "gpt-6.2-sol", Some("low")),
            ModelTier::SolLow,
        ),
    ];

    for (route, expected_tier) in cases {
        let identity = match ProviderIdentity::parse_route(&route) {
            Ok(identity) => identity,
            Err(error) => panic!("canonical route rejected: {error}"),
        };
        assert_eq!(identity.model_tier(), expected_tier);
        let expected_provider = match expected_tier {
            ModelTier::Auto => "ai-deals",
            ModelTier::SolLow => "openai-codex",
            unexpected => panic!("unexpected legacy tier {unexpected:?}"),
        };
        let expected_model = match expected_tier {
            ModelTier::Auto => "auto",
            ModelTier::SolLow => "gpt-6.2-sol",
            unexpected => panic!("unexpected legacy tier {unexpected:?}"),
        };
        assert_eq!(identity.provider(), expected_provider);
        assert_eq!(identity.model(), expected_model);
    }

    let rejected = [
        ("AI-DEALS", "auto", None),
        ("ai-deals", "auto", Some("low")),
        ("ai-deals", "AUTO", None),
        ("surplus", "auto", None),
        ("ai-deals", "gpt-6-luna", None),
        ("openai-codex", "GPT-6.2-SOL", Some("low")),
        ("openai-codex", "gpt-6.2-sol", Some("medium")),
        ("openai-codex", "gpt-6.2-sol", None),
    ];

    for (provider, model, effort) in rejected {
        assert_eq!(
            ProviderIdentity::parse_route(&route(provider, model, effort)),
            Err(unsupported(provider, model, effort)),
            "route must not normalize case, resolve aliases, or substitute a fallback"
        );
    }
}

#[test]
fn runtime_identity_and_receipts_cannot_drift_from_the_configured_route() {
    let route_value = route("openai-codex", "gpt-6.2-sol", Some("low"));
    let identity = match ProviderIdentity::parse_route(&route_value) {
        Ok(identity) => identity,
        Err(error) => panic!("canonical route rejected: {error}"),
    };
    let config = FleetJobConfig::from_identity(&identity);

    assert_eq!(
        config.verify_runtime_identity("openai-codex", "gpt-6.2-sol", Some("low")),
        Ok(())
    );
    assert!(matches!(
        config.verify_runtime_identity("ai-deals", "auto", None),
        Err(FleetIdentityError::IdentityMismatch { .. })
    ));
    for (provider, model, effort) in [
        ("OPENAI-CODEX", "gpt-6.2-sol", Some("low")),
        ("openai-codex", "GPT-6.2-SOL", Some("low")),
        ("surplus", "auto", None),
        ("openai-codex", "gpt-6.2-sol", Some("high")),
    ] {
        assert!(
            config
                .verify_runtime_identity(provider, model, effort)
                .is_err(),
            "runtime identity drift must not be normalized or routed elsewhere"
        );
    }
    assert_eq!(
        config.verify_runtime_identity("openai-codex", "gpt-6.2-sol", Some("high")),
        Err(unsupported("openai-codex", "gpt-6.2-sol", Some("high")))
    );

    let exact_receipt = route("openai-codex", "gpt-6.2-sol", Some("low"));
    assert_eq!(config.verify_receipt(&exact_receipt), Ok(()));
    assert_eq!(config.expected_receipt_identity(), exact_receipt);

    let missing_provider = json!({"model": "gpt-6.2-sol", "effort": "low"});
    assert_eq!(
        config.verify_receipt(&missing_provider),
        Err(FleetIdentityError::MissingField("provider"))
    );

    let missing_model = json!({"provider": "openai-codex", "effort": "low"});
    assert_eq!(
        config.verify_receipt(&missing_model),
        Err(FleetIdentityError::MissingField("model"))
    );

    let missing_effort = json!({"provider": "openai-codex", "model": "gpt-6.2-sol"});
    assert_eq!(
        config.verify_receipt(&missing_effort),
        Err(unsupported("openai-codex", "gpt-6.2-sol", None))
    );

    assert_eq!(
        config.verify_receipt(&Value::Null),
        Err(FleetIdentityError::InvalidIdentityShape)
    );
    let malformed_effort = json!({
        "provider": "openai-codex",
        "model": "gpt-6.2-sol",
        "effort": null
    });
    assert_eq!(
        config.verify_receipt(&malformed_effort),
        Err(FleetIdentityError::InvalidField("effort"))
    );

    let mismatched_provider = route("ai-deals", "auto", None);
    assert!(matches!(
        config.verify_receipt(&mismatched_provider),
        Err(FleetIdentityError::IdentityMismatch { .. })
    ));

    let mismatched_model = route("openai-codex", "gpt-6.2-sol", Some("low"));
    let mut mismatched_model = mismatched_model;
    mismatched_model["model"] = json!("auto");
    assert_eq!(
        config.verify_receipt(&mismatched_model),
        Err(unsupported("openai-codex", "auto", Some("low")))
    );

    let mismatched_effort = route("openai-codex", "gpt-6.2-sol", Some("medium"));
    assert_eq!(
        config.verify_receipt(&mismatched_effort),
        Err(unsupported("openai-codex", "gpt-6.2-sol", Some("medium")))
    );

    let case_variant_provider = route("OPENAI-CODEX", "gpt-6.2-sol", Some("low"));
    assert_eq!(
        config.verify_receipt(&case_variant_provider),
        Err(unsupported("OPENAI-CODEX", "gpt-6.2-sol", Some("low")))
    );

    let case_variant_model = route("openai-codex", "GPT-6.2-SOL", Some("low"));
    assert_eq!(
        config.verify_receipt(&case_variant_model),
        Err(unsupported("openai-codex", "GPT-6.2-SOL", Some("low")))
    );

    let provider_alias = route("surplus", "auto", None);
    assert_eq!(
        config.verify_receipt(&provider_alias),
        Err(unsupported("surplus", "auto", None))
    );
}
