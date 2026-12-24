use std::fs;
use std::path::Path;

use scarlett_core::fleet::{FleetError, FleetPolicy, ModelTier, ResourceBudget, ResourceCharge};
use scarlett_runtime::fleet_config::{FleetConfig, FleetConfigError};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn canonical_operator_config_preserves_lane_route_identity_and_resource_units() -> TestResult {
    let temp = tempfile::tempdir()?;
    let workspace = temp.path().join("workspace");
    fs::create_dir(&workspace)?;
    let runtime_checkout = workspace.join("runtime-checkout");
    fs::create_dir(&runtime_checkout)?;
    let checkout = temp.path().join("feeder-checkout");
    let state_file = temp.path().join("feeder-state.json");
    let config_path = temp.path().join("fleet.json");

    let operator_config = json!({
        "active": true,
        "policy": {
            "globalCap": 27,
            "solLowAutoRatio": 99,
            "budgets": {
                "builds": 123,
                "gpuSlots": 17,
                "memoryBytes": 5000000123_u64,
                "diskBytes": 9000000456_u64
            }
        },
        "lanes": [{
            "key": "operations",
            "projectId": "factory-project-ops",
            "projectName": "Operations",
            "projectPrefix": "ops",
            "modelPrefix": "catalog-metadata-only",
            "repoId": "trusted-repo-ops",
            "ownerId": "trusted-owner-ops",
            "owner": "operator-label",
            "actor": "factory-actor",
            "workspaceRoot": workspace,
            "checkout": checkout,
            "stateFile": state_file,
            "gpuSlots": 4,
            "maxActive": 11,
            "maxParked": 3,
            "pressure": {
                "lowDiskBytes": 6000000789_u64,
                "lowMemoryBytes": 7000000987_u64,
                "sampleIntervalSecs": 7,
                "maxAgeSecs": 21
            },
            "routes": [
                {
                    "role": "work",
                    "provider": "ai-deals",
                    "model": "auto",
                    "resources": {
                        "builds": 5,
                        "gpuSlots": 2,
                        "memoryBytes": 3000000123_u64,
                        "diskBytes": 4000000456_u64
                    }
                },
                {
                    "role": "review",
                    "provider": "openai-codex",
                    "model": "gpt-6.2-sol",
                    "effort": "low",
                    "resources": {
                        "builds": 8,
                        "gpuSlots": 3,
                        "memoryBytes": 8000000789_u64,
                        "diskBytes": 9000000123_u64
                    }
                }
            ],
            "publication": {
                "target": "operator/repository",
                "base": "main",
                "requireReviewerIdentity": true,
                "requireSignedReceipt": true
            }
        }]
    });
    fs::write(&config_path, serde_json::to_vec(&operator_config)?)?;

    let config = FleetConfig::load(Path::new(&config_path))?;
    let policy = config.policy();
    assert_eq!(policy.global_cap, 27);
    assert_eq!(policy.sol_low_auto_ratio, 99);
    assert_eq!(
        policy.budgets,
        ResourceBudget {
            builds: 123,
            gpu_slots: 17,
            memory_bytes: 5_000_000_123,
            disk_bytes: 9_000_000_456,
        }
    );
    assert_eq!(
        policy,
        FleetPolicy::new(
            27,
            99,
            ResourceBudget {
                builds: 123,
                gpu_slots: 17,
                memory_bytes: 5_000_000_123,
                disk_bytes: 9_000_000_456,
            }
        )?
    );

    assert_eq!(config.lanes().len(), 1);
    let lane = config
        .lane("factory-project-ops")
        .ok_or("configured lane missing")?;
    assert_eq!(lane.key(), "operations");
    assert_eq!(lane.project_id(), "factory-project-ops");
    assert_eq!(lane.project_name(), "Operations");
    assert_eq!(lane.repo_id(), "trusted-repo-ops");
    assert_eq!(lane.owner_id(), "trusted-owner-ops");
    assert_eq!(lane.owner(), "operator-label");
    assert_eq!(lane.actor(), Some("factory-actor"));
    assert_eq!(lane.project_prefix(), "ops");
    assert_eq!(lane.model_prefix(), "catalog-metadata-only");
    assert_eq!(lane.workspace_root(), workspace);
    assert_eq!(lane.checkout(), checkout);
    assert_eq!(lane.state_file(), state_file);
    assert_eq!(lane.gpu_slots(), 4);
    assert_eq!(lane.max_active(), 11);
    assert_eq!(lane.max_parked(), 3);
    assert_eq!(lane.pressure().low_disk_bytes, 6_000_000_789);
    assert_eq!(lane.pressure().low_memory_bytes, 7_000_000_987);
    assert_eq!(lane.pressure().checkout, workspace);
    assert_eq!(lane.pressure().sample_interval.as_secs(), 7);
    assert_eq!(lane.pressure().max_age.as_secs(), 21);
    let scope = config
        .workspace_scopes()
        .scopes()
        .first()
        .ok_or("runtime workspace scope missing")?;
    assert_eq!(scope.repo_id(), "trusted-repo-ops");
    assert_eq!(scope.owner_id(), "trusted-owner-ops");
    assert_eq!(scope.root().path(), workspace);
    let publication = lane.publication().ok_or("publication config missing")?;
    assert_eq!(publication.target(), "operator/repository");
    assert_eq!(publication.base(), "main");

    let implementer = config
        .route_for_role("factory-project-ops", "work")
        .ok_or("configured work route missing")?;
    assert_eq!(implementer.role(), "work");
    assert_eq!(implementer.model_tier(), ModelTier::Auto);
    assert_eq!(implementer.identity().provider(), "ai-deals");
    assert_eq!(implementer.identity().model(), "auto");
    assert_eq!(implementer.identity().effort(), None);
    assert_eq!(
        config.configured_route_for_role("factory-project-ops", "work")?,
        Some(implementer)
    );
    assert_eq!(
        implementer.resources(),
        ResourceCharge {
            builds: 5,
            gpu_slots: 2,
            memory_bytes: 3_000_000_123,
            disk_bytes: 4_000_000_456,
        }
    );

    let reviewer = config
        .route_for_role("factory-project-ops", "review")
        .ok_or("configured review route missing")?;
    assert_eq!(reviewer.role(), "review");
    assert_eq!(reviewer.model_tier(), ModelTier::SolLow);
    assert_eq!(reviewer.identity().provider(), "openai-codex");
    assert_eq!(reviewer.identity().model(), "gpt-6.2-sol");
    assert_eq!(reviewer.identity().effort(), Some("low"));
    assert_eq!(
        reviewer.resources(),
        ResourceCharge {
            builds: 8,
            gpu_slots: 3,
            memory_bytes: 8_000_000_789,
            disk_bytes: 9_000_000_123,
        }
    );

    assert!(config.lane("Factory-project-ops").is_none());
    assert!(config.lane("factory-project-ops-typo").is_none());
    assert!(
        config
            .route_for_role("factory-project-ops-typo", "work")
            .is_none()
    );
    assert!(
        config
            .route_for_role("factory-project-ops", "work-typo")
            .is_none()
    );
    assert!(matches!(
        config.configured_route_for_role("factory-project-ops", "work-typo"),
        Err(FleetConfigError::MissingRoute)
    ));
    assert_eq!(
        config.configured_route_for_role("factory-project-ops-typo", "implementer")?,
        None
    );

    assert!(matches!(
        FleetPolicy::new(
            27,
            98,
            ResourceBudget {
                builds: 0,
                gpu_slots: 0,
                memory_bytes: 0,
                disk_bytes: 0,
            }
        ),
        Err(FleetError::InvalidAutoRatio(98))
    ));
    Ok(())
}
