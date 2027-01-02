use std::collections::HashMap;
use std::error::Error;

use serde_json::json;
use uuid::Uuid;

use super::model::{AutomationReplace, ScheduleTrigger, Trigger};
use super::store::{
    AutomationRun, AutomationStore, StoreError, repository_name_for_test, run_json,
};
use super::*;
use crate::fresh_schema::tests::Lab;
use crate::units::contract::{Family, State};

#[path = "http_tests.rs"]
mod http_tests;

fn replacement(environment_id: &str) -> AutomationReplace {
    serde_json::from_value(json!({
        "name": "Nightly",
        "environment_id": environment_id,
        "target": {"kind": "git", "repo": "example-org/engine", "branch": "main"},
        "workflow": "release",
        "triggers": [
            {"type": "schedule", "id": "z-last", "enabled": false, "expression": "0 3 * * *"},
            {"type": "api", "id": "custom", "enabled": true},
            {"type": "schedule", "id": "a-first", "enabled": true, "expression": "0 4 * * *"}
        ]
    }))
    .unwrap_or_else(|error| panic!("fixture: {error}"))
}

fn environment_settings() -> super::super::configuration::EnvironmentSettings {
    super::super::configuration::EnvironmentSettings {
        provider: "docker".to_owned(),
        allow_local: false,
        cwd: None,
        image: super::super::configuration::ImageSettings {
            docker: Some("alpine:3.20".to_owned()),
            dockerfile: None,
        },
        resources: Default::default(),
        network: Default::default(),
        lifecycle: Default::default(),
        labels: HashMap::new(),
        env: HashMap::new(),
    }
}

#[test]
fn every_automations_operation_is_served() {
    let operations = crate::units::contract::OPERATIONS
        .iter()
        .filter(|operation| operation.slice == "FB11")
        .copied()
        .collect::<Vec<_>>();
    assert_eq!(operations.len(), 7);
    assert_eq!(
        operations
            .iter()
            .filter(|operation| operation.state == State::ExistingSurface)
            .count(),
        7
    );
    assert_eq!(
        operations
            .iter()
            .filter(|operation| operation.state == State::Typed501)
            .count(),
        0
    );
    assert!(
        operations
            .iter()
            .all(|operation| operation.family == Family::RunApi)
    );
    assert!(operations.iter().any(|operation| {
        operation.operation == "createAutomationRun"
            && operation.method == "POST"
            && operation.path == "/api/v1/automations/{id}/runs"
    }));
}

#[test]
fn run_summary_uses_nullable_start_and_full_repository_name() {
    let run = AutomationRun {
        id: Uuid::nil(),
        parent_id: None,
        title: "Nightly".to_owned(),
        goal: "release".to_owned(),
        workflow: Some("release".to_owned()),
        context: Some(
            json!({"repository_origin_url": "https://github.com/example-org/engine.git?ignored=yes"}),
        ),
        labels: json!({}),
        status: "running".to_owned(),
        archived_at: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        children: 0,
        automation_id: "nightly".to_owned(),
        automation_name: "Nightly".to_owned(),
        trigger_id: "manual".to_owned(),
        workflow_source: None,
        provenance_repository: None,
    };
    let body = run_json(&run).unwrap_or_else(|error| panic!("run json: {error}"));
    assert_eq!(body["repository"]["name"], "example-org/engine");
    assert!(body["timestamps"]["started_at"].is_null());
    assert!(body["timing"].is_null());
    assert_eq!(
        repository_name_for_test("git@github.com:example-org/engine.git").as_deref(),
        Some("example-org/engine")
    );
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn automation_store_preserves_order_scopes_and_environment_delete_lock()
-> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("fb11_automations").await? else {
        return Ok(());
    };
    let scope = ProjectScope::new("org-a", Uuid::new_v4());
    let other_project = ProjectScope::new("org-a", Uuid::new_v4());
    let other_org = ProjectScope::new("org-b", scope.project_id());
    let environments = PgConfigurationStore::new(lab.pool.clone(), false);
    let environment_id = ConfigurationId::new(ConfigurationKind::Environment, "default")?;
    let environment = environments
        .create(
            scope.clone(),
            environment_id.clone(),
            environment_settings(),
        )
        .await?;
    let other_environment = environments
        .create(
            other_project.clone(),
            environment_id.clone(),
            environment_settings(),
        )
        .await?;
    let automations = AutomationStore::new(lab.pool.clone());
    let created = automations
        .create(&scope, "nightly", replacement("default"))
        .await?;
    let ids = created
        .triggers
        .iter()
        .map(super::model::trigger_id)
        .collect::<Vec<_>>();
    assert_eq!(ids, ["manual", "z-last", "a-first"]);
    assert!(matches!(
        &created.triggers[1],
        Trigger::Schedule(ScheduleTrigger { enabled: false, .. })
    ));
    let loaded = automations.get(&scope, "nightly").await?;
    assert_eq!(loaded.triggers, created.triggers);
    assert!(matches!(
        automations.get(&other_project, "nightly").await,
        Err(StoreError::NotFound(_))
    ));
    assert!(matches!(
        automations.get(&other_org, "nightly").await,
        Err(StoreError::NotFound(_))
    ));

    let delete = environments
        .delete(
            scope.clone(),
            environment_id.clone(),
            environment.revision.clone(),
        )
        .await;
    assert!(matches!(
        delete,
        Err(ConfigurationError::EnvironmentInUse(_))
    ));
    environments
        .delete(
            other_project.clone(),
            environment_id.clone(),
            other_environment.revision,
        )
        .await?;
    automations
        .delete(&scope, "nightly", &created.revision)
        .await?;
    environments
        .delete(scope.clone(), environment_id.clone(), environment.revision)
        .await?;
    lab.finish().await
}

#[tokio::test]
#[ignore = "requires DATABASE_URL and SCARLETT_TEST_DISPOSABLE_DB=yes for a fresh disposable database"]
async fn concurrent_create_and_environment_delete_cannot_leave_dangling_reference()
-> Result<(), Box<dyn Error>> {
    let Some(lab) = Lab::open("fb11_environment_race").await? else {
        return Ok(());
    };
    for create_first in [true, false] {
        let scope = ProjectScope::new("org-a", Uuid::new_v4());
        let environments = PgConfigurationStore::new(lab.pool.clone(), false);
        let id = ConfigurationId::new(ConfigurationKind::Environment, "default")?;
        let environment = environments
            .create(scope.clone(), id.clone(), environment_settings())
            .await?;
        let automations = AutomationStore::new(lab.pool.clone());
        let create = automations.create(&scope, "nightly", replacement("default"));
        let delete = environments.delete(scope.clone(), id.clone(), environment.revision.clone());
        let (created, deleted) = if create_first {
            let created = create.await;
            let deleted = delete.await;
            (created, deleted)
        } else {
            let deleted = delete.await;
            let created = create.await;
            (created, deleted)
        };
        match (created, deleted) {
            (Ok(created), Err(ConfigurationError::EnvironmentInUse(_))) => {
                automations
                    .delete(&scope, "nightly", &created.revision)
                    .await?;
                environments.delete(scope, id, environment.revision).await?;
            }
            (Err(StoreError::EnvironmentNotFound(_)), Ok(())) => {}
            (created, deleted) => panic!("invalid race outcome: {created:?}, {deleted:?}"),
        }
    }
    lab.finish().await
}
