use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;

use super::{
    PhaseKind, RegisteredBoard, create_custom_board, keeps_review_placements, load_work_board,
    ready_registry_snapshot, registry_snapshot, review_board_in_use, review_placements_kept,
    seed_new_project, work_definition_ready, work_seed,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const ORG: &str = "local";
const PROJECT: &str = "34f6e54e-862d-4dbd-94c1-505b2526c5cd";

async fn project() -> TestResult<(ReplayDb, PgPool)> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, $2, 'owner', 'Registry', now(), now())",
    )
    .bind(PROJECT)
    .bind(ORG)
    .execute(&pool)
    .await?;
    Ok((db, pool))
}

async fn store_board(pool: &PgPool, actor: &str, board: Value) -> TestResult {
    assert!(create_custom_board(pool, ORG, PROJECT, actor, &serde_json::from_value(board)?).await?);
    Ok(())
}

async fn place(pool: &PgPool, board: &str, stages: Value) -> TestResult {
    sqlx::query(
        "WITH item AS (INSERT INTO factory_work_items \
             (id, org_id, factory_project_id, title, created_at, updated_at) \
             VALUES (gen_random_uuid(), $1, $2, 'Placement', now(), now()) RETURNING id) \
         INSERT INTO factory_board_items \
             (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, \
              created_by, created_at, updated_at) \
         SELECT gen_random_uuid(), $1, $2, id::text, $3, $4, '[]', '{}', 'owner', now(), now() \
         FROM item",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(board)
    .bind(stages)
    .execute(pool)
    .await?;
    Ok(())
}

async fn leave_legacy_placement(pool: &PgPool, board: &str, stages: Value) -> TestResult {
    sqlx::query(
        "CREATE TABLE work_items (id uuid PRIMARY KEY, org_id text, factory_project_id text, \
                                  board text, stages jsonb, updated_at timestamptz)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO work_items VALUES (gen_random_uuid(), $1, $2, $3, $4, statement_timestamp())",
    )
    .bind(ORG)
    .bind(PROJECT)
    .bind(board)
    .bind(stages)
    .execute(pool)
    .await?;
    Ok(())
}

fn board_keys(boards: &[RegisteredBoard]) -> Vec<&str> {
    boards
        .iter()
        .map(|board| board.arrival.id.as_str())
        .collect()
}

#[tokio::test]
async fn fresh_project_seeds_native_work_without_a_legacy_table() -> TestResult {
    let (_db, pool) = project().await?;
    let legacy_table: bool = sqlx::query_scalar("SELECT to_regclass('work_items') IS NOT NULL")
        .fetch_one(&pool)
        .await?;
    assert!(!legacy_table);
    assert!(!work_definition_ready(&pool, ORG, PROJECT).await?);

    seed_new_project(&pool, ORG, PROJECT).await?;
    let mut connection = pool.acquire().await?;
    let first = ready_registry_snapshot(&mut connection, ORG, PROJECT)
        .await?
        .expect("new project registry was not prepared");
    let work = first.work.as_ref().expect("missing persisted Work board");
    let id = work.id().to_owned();
    assert_eq!(work.created_by, "factory:new-project");
    assert_eq!(work.revision, 1);
    assert_eq!(
        work.definition["phases"][0]["nextPhases"],
        json!(["planning", "pr-review", "done", "canceled"])
    );
    assert!(!first.keeps_review_placements());
    let boards = first.compile();
    assert_eq!(board_keys(&boards), ["work"]);
    let arrival = &boards[0].arrival;
    assert_eq!(arrival.initial_phase, "intake");
    assert_eq!(arrival.build.as_deref(), Some("execute"));
    assert_eq!(arrival.pull_request_review.as_deref(), Some("pr-review"));
    assert_eq!(arrival.completed_phase.as_deref(), Some("done"));
    assert!(!arrival.phase_kinds.contains_key("triage"));

    seed_new_project(&pool, ORG, PROJECT).await?;
    assert!(work_definition_ready(&pool, ORG, PROJECT).await?);
    let persisted = load_work_board(&mut connection, ORG, PROJECT)
        .await?
        .expect("missing Work board after reseeding");
    assert_eq!(persisted.id(), id);
    assert_eq!(persisted.revision, 1);
    Ok(())
}

#[tokio::test]
async fn native_review_placements_keep_review_visible_but_stale_legacy_rows_do_not() -> TestResult {
    let (_db, pool) = project().await?;
    place(&pool, "review", json!(["done", "canceled"])).await?;
    leave_legacy_placement(&pool, "review", json!(["review"])).await?;
    let mut connection = pool.acquire().await?;
    assert!(!keeps_review_placements(&mut connection, ORG, PROJECT).await?);

    seed_new_project(&pool, ORG, PROJECT).await?;
    store_board(
        &pool,
        "factory",
        json!({
            "key": "review", "name": "Review", "phases": [
                {"key": "intake", "name": "Intake", "kind": "resting"},
                {"key": "review", "name": "Reviewing", "kind": "working"},
                {"key": "done", "name": "Done", "kind": "terminal"},
                {"key": "canceled", "name": "Canceled", "kind": "terminal"}
            ]
        }),
    )
    .await?;

    let closed = ready_registry_snapshot(&mut connection, ORG, PROJECT)
        .await?
        .expect("missing ready registry");
    assert!(!closed.keeps_review_placements());
    assert!(!review_board_in_use(&mut connection, ORG, PROJECT).await?);
    assert!(!review_placements_kept(&mut connection, ORG, PROJECT).await?);
    assert_eq!(board_keys(&closed.compile()), ["work"]);

    place(&pool, "review", json!(["done", "review"])).await?;
    let open = registry_snapshot(&pool, ORG, PROJECT).await?;
    assert!(open.retired_review_in_use);
    assert!(keeps_review_placements(&mut connection, ORG, PROJECT).await?);
    assert!(review_placements_kept(&mut connection, ORG, PROJECT).await?);
    assert_eq!(open.phase_roles()["review"]["review"], "review");
    let boards = open.compile();
    assert_eq!(board_keys(&boards), ["work", "review"]);
    assert_eq!(
        boards[1].arrival.pull_request_review.as_deref(),
        Some("review")
    );
    Ok(())
}

fn custom_review(key: &str, name: &str) -> Value {
    json!({"key": key, "name": name, "phases": [
        {"key":"ready", "name":"Ready", "kind":"resting", "nextPhases":["ship"]},
        {"key":"ship", "name":"Ship", "kind":"working", "nextPhases":["verify", "pull-review", "published"]},
        {"key":"verify", "name":"Verify", "kind":"working", "nextPhases":["published"],
         "runner":{"context":"review"}, "tools":["factory_record_review_verdict"]},
        {"key":"pull-review", "name":"Pull Review", "kind":"working", "nextPhases":["published"],
         "runner":{"context":"review"}, "tools":["factory_review_source"]},
        {"key":"published", "name":"Published", "kind":"terminal"}
    ]})
}

#[tokio::test]
async fn native_occupancy_protects_custom_phases_during_lazy_migration() -> TestResult {
    let (_db, pool) = project().await?;
    store_board(&pool, "owner", custom_review("review", "Release Review")).await?;
    store_board(&pool, "owner", custom_review("Zoo", "Zoo Releases")).await?;
    store_board(&pool, "owner", work_seed()).await?;
    store_board(&pool, "owner", custom_review("billing", "Billing Releases")).await?;
    sqlx::query("UPDATE factory_boards SET position = 1 WHERE board_key = 'billing'")
        .execute(&pool)
        .await?;
    place(&pool, "review", json!(["verify"])).await?;
    leave_legacy_placement(&pool, "billing", json!(["verify"])).await?;

    let snapshot = registry_snapshot(&pool, ORG, PROJECT).await?;
    assert!(snapshot.prepared);
    assert!(work_definition_ready(&pool, ORG, PROJECT).await?);
    assert!(snapshot.keeps_review_placements());
    assert!(!snapshot.retired_review_in_use);
    assert_eq!(snapshot.phase_roles()["review"]["verify"], "review");
    let boards = snapshot.compile();
    assert_eq!(board_keys(&boards), ["work", "review", "billing", "Zoo"]);
    assert_eq!(boards[1].name, "Release Review");
    assert_eq!(boards[1].arrival.initial_phase, "ready");
    assert_eq!(
        boards[1].arrival.phase_kinds.get("verify"),
        Some(&PhaseKind::Working)
    );
    assert_eq!(
        boards[1].arrival.completed_phase.as_deref(),
        Some("published")
    );
    assert!(!boards[2].arrival.phase_kinds.contains_key("verify"));

    let mut connection = pool.acquire().await?;
    let ready = ready_registry_snapshot(&mut connection, ORG, PROJECT)
        .await?
        .expect("missing ready registry after lazy migration");
    let stored = ready
        .stored
        .iter()
        .find(|board| board.key == "billing")
        .expect("missing migrated Billing board");
    assert_eq!(
        stored.definition["phases"][1]["nextPhases"],
        json!(["pull-review", "published"])
    );
    assert_eq!(stored.revision, 2);
    Ok(())
}
