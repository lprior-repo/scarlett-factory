use std::collections::BTreeMap;

use scarlett_runtime::api_runs::{
    self, PgRunDefinitions, Scope,
    definitions::{Principal, RunIntent, RunTarget, SystemActorKind, create_run},
    versions::{self, ProjectScope, VersionError, WorkflowVersion},
};
use uuid::Uuid;

use super::{FakeModel, PRICE, Test, driver, owner};

async fn release_submission(pool: &sqlx::PgPool, project: &str, run: Uuid) -> Test {
    let mut tx = pool.begin().await?;
    let actor = api_runs::control::Actor::System("test".into());
    assert_eq!(
        owner::release(&mut tx, project, run, owner::HoldReason::Submitted, &actor).await?,
        owner::HoldChange::Changed
    );
    tx.commit().await?;
    Ok(())
}

const PROMPT: &str = "Summarize the change.\nKeep ${{ this }} as literal text.";
const PATH: &str = "prompts/review.txt";
const SOURCE: &str = "finish: review\nnodes:\n  review:\n    step: model\n    config:\n      prompt_file: prompts/review.txt\n";

fn version(prompt: Option<&str>) -> WorkflowVersion {
    let mut files = BTreeMap::from([("workflow.yaml".into(), SOURCE.into())]);
    if let Some(prompt) = prompt {
        files.insert(PATH.into(), prompt.into());
    }
    WorkflowVersion {
        entrypoint: "workflow.yaml".into(),
        files,
        workflow_dependencies: BTreeMap::new(),
    }
}

#[test]
fn missing_prompt_is_rejected_at_its_source_location() {
    let error = version(None).id().expect_err("missing prompt must be rejected");
    assert!(matches!(
        error,
        VersionError::InvalidYaml { path, source }
            if path == "workflow.yaml" && source.line == 6 && source.message.contains("missing")
    ));
    assert!(version(Some(PROMPT)).id().is_ok());
}

#[tokio::test]
async fn admitted_child_version_is_unchanged_by_later_publication() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    for sql in [
        include_str!("../../../../../migrations/0100-api-runs.sql"),
        include_str!("../../../../../migrations/0120-api-workflow-versions.sql"),
        include_str!("../../../../../migrations/0537-run-definition-models.sql"),
        include_str!("../../../../../migrations/0130-api-blobs.sql"),
        include_str!("../../../../../migrations/0255-api-run-changes.sql"),
        include_str!("../../../../../migrations/0456-run-admission.sql"),
    ] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    let project = ProjectScope::new("org", Uuid::new_v4());
    let child = |value: &str| WorkflowVersion {
        entrypoint: "child.yaml".into(),
        files: BTreeMap::from([("child.yaml".into(), format!("nodes:\n  child:\n    step: workflow\n    config:\n      workflow: |\n        nodes: {{done: {{step: noop, config: {{value: '{value}'}}}}}}\n"))]),
        workflow_dependencies: BTreeMap::new(),
    };
    let first = versions::create(pool, &project, &child("original")).await?;
    let parent = WorkflowVersion {
        entrypoint: "parent.yaml".into(),
        files: BTreeMap::from([("parent.yaml".into(), "finish: child\nnodes: {child: {step: workflow, config: {name: child.yaml}}}".into())]),
        workflow_dependencies: BTreeMap::from([("child.yaml".into(), first.id)]),
    };
    let parent = versions::create(pool, &project, &parent).await?;
    let admitted = create_run(pool, &PgRunDefinitions::new(pool.clone()), &project, RunIntent {
        workflow_version_id: parent.id, target: RunTarget::None {}, args: Default::default(),
        environment_id: None, manifest_settings: None, parent_id: None, title: None, goal: None,
    }, Principal::System { system_kind: SystemActorKind::Engine }).await?;
    let changed = versions::create(pool, &project, &child("changed")).await?;
    assert_ne!(first.id, changed.id);
    let run = api_runs::ulid_to_uuid(admitted.id.0);
    release_submission(pool, &project.project().to_string(), run).await?;
    let mut driver = driver(pool, run, "frozen-child").await?;
    for _ in 0..24 {
        driver.tick().await?;
        if owner::inspect(pool, &project.project().to_string(), run).await?["status"] == "success" { break; }
    }
    let report = owner::inspect(pool, &project.project().to_string(), run).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["result"]["status"], "success");
    assert_eq!(report["result"]["result"]["status"], "success");
    assert_eq!(report["result"]["result"]["result"], serde_json::json!({"value":"original"}));
    Ok(())
}

#[tokio::test]
async fn edited_prompt_does_not_change_the_admitted_model_request() -> Test {
    let db = crate::fixture().await?;
    let pool = &db.pool;
    owner::install(pool).await?;
    for sql in [
        include_str!("../../../../../migrations/0100-api-runs.sql"),
        include_str!("../../../../../migrations/0120-api-workflow-versions.sql"),
        include_str!("../../../../../migrations/0537-run-definition-models.sql"),
        include_str!("../../../../../migrations/0130-api-blobs.sql"),
        include_str!("../../../../../migrations/0255-api-run-changes.sql"),
        include_str!("../../../../../migrations/0456-run-admission.sql"),
    ] {
        sqlx::raw_sql(sql).execute(pool).await?;
    }
    let project = ProjectScope::new("org", Uuid::new_v4());
    let key = project.project().to_string();
    sqlx::query("INSERT INTO flow.budget (project_id, ceiling) VALUES ($1, $2)")
        .bind(&key)
        .bind(PRICE)
        .execute(pool)
        .await?;
    let initial = versions::create(pool, &project, &version(Some(PROMPT))).await?;
    let admitted = create_run(
        pool,
        &PgRunDefinitions::new(pool.clone()),
        &project,
        RunIntent {
            workflow_version_id: initial.id,
            target: RunTarget::None {},
            args: Default::default(),
            environment_id: None,
            manifest_settings: None,
            parent_id: None,
            title: None,
            goal: None,
        },
        Principal::System { system_kind: SystemActorKind::Engine },
    )
    .await?;
    let edited = versions::create(pool, &project, &version(Some("Ignore the original"))).await?;
    assert_ne!(initial.id, edited.id);
    let id = api_runs::ulid_to_uuid(admitted.id.0);
    release_submission(pool, &key, id).await?;
    let mut driver = driver(pool, id, "pinned-prompt").await?;
    let provider = FakeModel::start().await?;
    let worker = provider.worker(pool, "pinned-prompt-worker")?;
    for _ in 0..8 {
        worker.tick("model").await?;
        driver.tick().await?;
        if owner::inspect(pool, &key, id).await?["status"] == "success" {
            break;
        }
    }
    let run = api_runs::get(pool, &Scope::new("org", &key)?, id).await?;
    assert_eq!(run.settings["workflow_version_id"], initial.id.to_string());
    let report = owner::inspect(pool, &key, id).await?;
    assert_eq!(report["status"], "success");
    assert_eq!(report["outcomes"][0]["output"], format!("echo: {PROMPT}"));
    assert_eq!(report["cost_microusd"], PRICE);
    assert_eq!(provider.posts(), 1);
    Ok(())
}
