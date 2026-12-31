use super::factory_schema;
use sqlx::PgPool;
use std::error::Error;

const PUBLICATION: &str = include_str!("../../../../migrations/protected-publication-effects.sql");
const ARCHIVE: &str = include_str!("../../../../migrations/factory-work-item-attempt-archive.sql");
const FUNDING: &str = include_str!("../../../../migrations/factory-work-item-funding.sql");

async fn refused(pool: &PgPool, sql: &str, code: &str, invariant: &str) {
    let error = sqlx::query(sql).execute(pool).await.expect_err(invariant);
    let failure = error.as_database_error().expect("PostgreSQL error");
    assert_eq!(failure.code().as_deref(), Some(code), "{error}");
    assert!(
        failure.constraint() == Some(invariant) || failure.message().contains(invariant),
        "wrong rejection for {invariant}: {error}"
    );
}

#[tokio::test]
#[ignore = "requires an explicitly opted-in disposable loopback PostgreSQL database"]
async fn formal_invariants_reject_illegal_writes() -> Result<(), Box<dyn Error>> {
    factory_schema::with_factory_pool("formal", |pool, schema| async move {
        let publication = PUBLICATION.replace("public.", &format!("{schema}."));
        for _ in 0..2 {
            for migration in [publication.as_str(), ARCHIVE, FUNDING] {
                sqlx::raw_sql(migration).execute(&pool).await?;
            }
        }
        sqlx::raw_sql(
            "INSERT INTO scarlett_protected_publication_effects
                (effect_id, task_id, generation, repository, destination, candidate_branch,
                 expected_previous, tree, message, author_id, approver_id, outcome)
             VALUES (repeat('a',64), 'task', 1, 'repo', 'main', 'candidate', 'old',
                     'tree', 'publish', 'alice', 'bob', 'prepared');
             UPDATE scarlett_protected_publication_effects SET outcome='published',
                 published_at=clock_timestamp(), candidate_commit='first';
             UPDATE scarlett_protected_publication_effects SET candidate_commit='first';",
        ).execute(&pool).await?;
        refused(&pool,
            "INSERT INTO scarlett_protected_publication_effects
                (effect_id, task_id, generation, repository, destination, candidate_branch,
                 expected_previous, tree, candidate_commit, message, author_id, approver_id,
                 outcome, published_at)
             VALUES (repeat('b',64), 'task', 1, 'repo', 'other', 'candidate-2', 'old',
                     'tree-2', 'second', 'publish', 'alice', 'bob', 'published', now())",
            "23505", "scarlett_protected_publication_effects_task_gen_published_uidx").await;
        refused(&pool,
            "UPDATE scarlett_protected_publication_effects SET outcome='prepared', published_at=NULL",
            "23514", "immutable").await;
        refused(&pool, "DELETE FROM scarlett_protected_publication_effects",
            "23514", "cannot be deleted").await;
        refused(&pool,
            "INSERT INTO scarlett_protected_publication_effects
                (effect_id, task_id, generation, repository, destination, candidate_branch,
                 expected_previous, tree, message, author_id, approver_id, outcome)
             VALUES (repeat('b',64), 'task-2', 1, 'repo', 'main', 'candidate', 'old',
                     'tree', 'publish', '   ', 'bob', 'prepared')",
            "23514", "scarlett_protected_publication_effects_nonblank_actors_check").await;

        sqlx::raw_sql(
            "INSERT INTO factory_work_item_attempt_archive
                (pending_start_id, org_id, factory_project_id, work_item_id, work_item_generation,
                 attempt_ordinal, parent, observed_parent, boundary, outcome, terminal_reason,
                 lease_owner, claim_generation, effect_history, available_at, retired_at)
             VALUES (gen_random_uuid(), 'org', 'proj', 'work', 1, 1, 'p', 'q', 'seal',
                     'exhausted-budget', 'budget-exhausted', 'w', 1, '[]', now(), now()),
                    (gen_random_uuid(), 'org', 'proj', 'retry', 1, 1, 'p', 'q', 'seal',
                     'retrying', NULL, 'w', 1, '[]', now() + interval '5 seconds', now())",
        ).execute(&pool).await?;
        refused(&pool, "UPDATE factory_work_item_attempt_archive SET parent='new'",
            "23514", "append-only").await;
        refused(&pool,
            "INSERT INTO factory_work_item_attempt_archive
             SELECT pending_start_id, org_id, factory_project_id, work_item_id, 2, 2, parent,
                    observed_parent, boundary, 'retrying', NULL, lease_owner, 2, effect_history,
                    now(), now() FROM factory_work_item_attempt_archive WHERE work_item_id='work'",
            "23514", "absorbing").await;
        refused(&pool,
            "INSERT INTO factory_work_item_attempt_archive
             SELECT gen_random_uuid(), org_id, factory_project_id, work_item_id, 2, 2, parent,
                    observed_parent, boundary, 'retrying', NULL, lease_owner, 2, effect_history,
                    now() - interval '1 second', now() FROM factory_work_item_attempt_archive
             WHERE work_item_id='retry'",
            "23514", "factory_work_item_attempt_archive_time_order_check").await;

        sqlx::raw_sql(
            "WITH reserved AS (
                INSERT INTO factory_work_item_funding_reservations
                    (pending_start_id, org_id, factory_project_id, work_item_id,
                     work_item_generation, attempt_ordinal, lease_owner, claim_generation,
                     granted_microusd, remaining_microusd)
                VALUES (gen_random_uuid(), 'org', 'proj', 'work', 1, 1, 'w', 1, 1000, 500)
                RETURNING pending_start_id)
             INSERT INTO factory_work_item_funding_tickets
                (ticket_id, pending_start_id, org_id, factory_project_id, work_item_id,
                 work_item_generation, attempt_ordinal, lease_owner, claim_generation,
                 call_number, provider, model, scope, reserved_microusd, actual_microusd, status)
             SELECT gen_random_uuid(), pending_start_id, 'org', 'proj', 'work', 1, 1, 'w', 1,
                    1, 'provider', 'model', 'run', 500, 400, 'settled' FROM reserved;
             UPDATE factory_work_item_funding_tickets SET settled_reason='invoice';",
        ).execute(&pool).await?;
        refused(&pool,
            "UPDATE factory_work_item_funding_tickets SET status='held', actual_microusd=NULL",
            "23514", "settled funding ticket").await;
        Ok(())
    }).await
}
