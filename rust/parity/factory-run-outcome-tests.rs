use super::*;
use crate::units::factory_mastra_api_agent_controller::test_support::storage_at;

const PROJECT: &str = "f3300000-0000-4000-8000-000000000001";
const WORK: &str = "f3300000-0000-4000-8000-000000000002";
const CARD: &str = "f3300000-0000-4000-8000-000000000003";
const BINDING: &str = "f3300000-0000-4000-8000-000000000004";
const RUN: &str = "fixture-audited-kickoff";

#[tokio::test]
async fn phase_settlement_ignores_a_reset_report_and_commits_version_with_the_move()
-> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let db = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let storage = storage_at(&db.url());
    let pool = &storage.pool;
    let feed = Feed::default();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at)
                 VALUES ($1::uuid, 'local', 'local', 'Fixture', now(), now())")
        .bind(PROJECT).execute(pool).await?;
    super::super::factory_intake_registry::seed_new_project(pool, LOCAL, PROJECT).await?;
    sqlx::query("INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at)
                 VALUES ($1::uuid, 'local', $2, 'Fixture', now(), now())")
        .bind(WORK).bind(PROJECT).execute(pool).await?;
    sqlx::query("INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages,
                 stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at)
                 VALUES ($1::uuid, 'local', $2, $3, 'work', '[\"execute\"]', $4, '{}', '{}',
                         1, 'local', now(), now(), now())")
        .bind(CARD).bind(PROJECT).bind(WORK)
        .bind(json!([{"stage":"execute","enteredAt":"2000-01-01T00:00:00.000Z","by":"local"}]))
        .execute(pool).await?;
    sqlx::query("INSERT INTO factory_run_bindings (id, org_id, factory_project_id, work_item_id, role,
                 thread_id, resource_id, session_id, branch, status, created_at)
                 VALUES ($1::uuid, 'local', $2, $3, 'work', 'thread', 'resource', 'session', 'main', 'active', now())")
        .bind(BINDING).bind(PROJECT).bind(CARD).execute(pool).await?;
    let binding = RunBinding {
        id: BINDING.to_owned(), thread_id: "thread".into(),
        resource_id: "resource".into(), session_id: "session".into(),
    };
    let args = json!({"outcome":"done","reason":"Completed fixture"});
    prepare(&storage, &binding, RUN).await?.ok_or("outcome missing")?
        .execute(&storage, &feed, &args).await?;
    sqlx::query("UPDATE factory_boards SET revision = revision + 1 WHERE org_id='local' AND factory_project_id=$1 AND board_key='work'")
        .bind(PROJECT).execute(pool).await?;
    assert!(matches!(finish(&storage, &feed, &binding, RUN).await, Ok(Finished::Superseded)));
    let ingress = format!("phase-outcome:{BINDING}:{RUN}");
    assert!(matches!(phase_outcome_recorded(&storage, PROJECT, &ingress).await, Ok(None)));

    prepare(&storage, &binding, RUN).await?.ok_or("outcome missing after reset")?
        .execute(&storage, &feed, &args).await?;
    let snapshot = || sqlx::query_as::<_, (Value, String, String)>(
        "SELECT b.stages, r.status, v.version FROM factory_board_items b
         JOIN factory_run_bindings r ON r.work_item_id=b.id::text
         JOIN factory_board_versions v ON v.org_id=b.org_id AND v.factory_project_id=b.factory_project_id
         WHERE b.id=$1::uuid AND r.id=$2::uuid",
    ).bind(CARD).bind(BINDING).fetch_one(pool);
    let before = snapshot().await?;
    sqlx::raw_sql("CREATE FUNCTION reject_phase_version() RETURNS trigger LANGUAGE plpgsql AS $$
                    BEGIN RAISE EXCEPTION 'reject version bump'; END $$;
                   CREATE TRIGGER reject_phase_version BEFORE UPDATE ON factory_board_versions
                    FOR EACH ROW EXECUTE FUNCTION reject_phase_version()")
        .execute(pool).await?;
    assert!(matches!(finish(&storage, &feed, &binding, RUN).await, Err(FinishError::Store(_))));
    assert_eq!(snapshot().await?, before);
    assert!(matches!(phase_outcome_recorded(&storage, PROJECT, &ingress).await, Ok(None)));
    sqlx::query("DROP TRIGGER reject_phase_version ON factory_board_versions").execute(pool).await?;
    assert!(matches!(finish(&storage, &feed, &binding, RUN).await, Ok(Finished::Accepted)));
    let (stages, status, version) = snapshot().await?;
    assert_eq!(stages, json!(["done"]));
    assert_eq!(status, "revoked");
    assert_ne!(version, before.2);
    assert!(matches!(phase_outcome_recorded(&storage, PROJECT, &ingress).await, Ok(Some(Finished::Accepted))));
    Ok(())
}
