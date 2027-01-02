use uuid::Uuid;

use super::{PinnedProvenance, WorkflowSourcePin, get_provenance, record_provenance_in};
use crate::api_runs::{Identity, Scope, Start};

fn sample(run_id: Uuid) -> PinnedProvenance {
    PinnedProvenance::new(
        run_id,
        "https://example.invalid/acme/project.git".to_owned(),
        "main".to_owned(),
        "0123456789abcdef0123456789abcdef01234567".to_owned(),
        Some(WorkflowSourcePin {
            repository: "https://example.invalid/acme/workflows.git".to_owned(),
            base_branch: "release".to_owned(),
            resolved_sha: "ABCDEF0123456789ABCDEF0123456789ABCDEF01".to_owned(),
        }),
    )
    .unwrap()
}

#[test]
fn provenance_derives_run_branch_and_normalizes_workflow_sha() {
    let run_id = Uuid::new_v4();
    let provenance = sample(run_id);
    assert_eq!(
        provenance.run_branch,
        format!("scarlett/run-{}", super::super::uuid_to_ulid(run_id))
    );
    assert_eq!(
        provenance.workflow_source.unwrap().resolved_sha,
        "abcdef0123456789abcdef0123456789abcdef01"
    );
}

#[test]
fn provenance_rejects_credentials_and_unsafe_refs() {
    let run_id = Uuid::new_v4();
    assert!(
        PinnedProvenance::new(
            run_id,
            "https://token@example.invalid/acme/project.git".to_owned(),
            "main".to_owned(),
            "0123456789abcdef0123456789abcdef01234567".to_owned(),
            None,
        )
        .is_err()
    );
    assert!(
        PinnedProvenance::new(
            run_id,
            "https://example.invalid/acme/project.git".to_owned(),
            "main..other".to_owned(),
            "0123456789abcdef0123456789abcdef01234567".to_owned(),
            None,
        )
        .is_err()
    );
}

#[tokio::test]
async fn scoped_provenance_round_trip_and_foreign_reads() -> Result<(), Box<dyn std::error::Error>>
{
    let url = std::env::var("SCARLETT_PG_TEST_URL")?;
    let pool = sqlx::PgPool::connect(&url).await?;
    crate::flow::owner::install(&pool).await?;
    sqlx::raw_sql(include_str!("../../../../migrations/0100-api-runs.sql"))
        .execute(&pool)
        .await?;
    sqlx::raw_sql(include_str!(
        "../../../../migrations/0255-api-run-changes.sql"
    ))
    .execute(&pool)
    .await?;
    sqlx::raw_sql(include_str!(
        "../../../../migrations/0492-fb11-run-provenance.sql"
    ))
    .execute(&pool)
    .await?;
    let project = Uuid::new_v4().to_string();
    let scope = Scope::new("org", project)?;
    let run_id = crate::api_runs::start(
        &pool,
        &scope,
        Start {
            identity: Identity::Key("provenance".to_owned()),
            source: "finish: done\nnodes:\n  done:\n    step: noop\n    config: {}\n".to_owned(),
            context: serde_json::json!({}),
            title: "provenance".to_owned(),
            parent: None,
            labels: serde_json::json!({}),
            settings: serde_json::json!({}),
            alias: None,
        },
    )
    .await?
    .id;
    let provenance = sample(run_id);
    let mut transaction = pool.begin().await?;
    record_provenance_in(&mut transaction, &scope, run_id, &provenance).await?;
    transaction.commit().await?;
    assert_eq!(
        get_provenance(&pool, &scope, run_id).await?,
        Some(provenance)
    );
    let foreign = Scope::new("org", Uuid::new_v4().to_string())?;
    assert_eq!(get_provenance(&pool, &foreign, run_id).await?, None);
    let error = sqlx::query(
        "UPDATE public.scarlett_api_run_provenance SET base_branch = 'other'
         WHERE org = 'org' AND project = $1 AND run_id = $2",
    )
    .bind(scope.project())
    .bind(run_id)
    .execute(&pool)
    .await;
    assert!(error.is_err());
    Ok(())
}
