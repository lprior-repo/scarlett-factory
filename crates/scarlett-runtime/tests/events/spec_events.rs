#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
use scarlett_core::failure::FailureClass;
use scarlett_runtime::events::*;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};

async fn board(pool: &PgPool) {
    sqlx::raw_sql(include_str!("fixtures/schema.sql"))
        .execute(pool)
        .await
        .unwrap();
}

async fn installed(pool: &PgPool) {
    board(pool).await;
    ensure_schema(pool).await.unwrap();
}

async fn card(pool: &PgPool, history: Value) -> String {
    sqlx::query_scalar(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, stages, \
         stage_history, sessions, created_by, created_at, updated_at) \
         VALUES (gen_random_uuid(), 'org', 'p1', 'w1', NULL, '[]', $1, '{}', 't', now(), now()) RETURNING id::text",
    )
    .bind(history)
    .fetch_one(pool)
    .await
    .unwrap()
}

async fn set_history(pool: &PgPool, id: &str, history: Value) {
    sqlx::query("UPDATE factory_board_items SET stage_history = $2 WHERE id = $1::uuid")
        .bind(id)
        .bind(history)
        .execute(pool)
        .await
        .unwrap();
}

async fn stage_events(pool: &PgPool, id: &str) -> Vec<(String, String, String, Option<String>)> {
    sqlx::query(
        "SELECT kind, phase, to_char(at AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.MS') AS at, actor \
         FROM scarlett.event WHERE card_id = $1 ORDER BY at, kind",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|row| (row.get("kind"), row.get("phase"), row.get("at"), row.get("actor")))
    .collect()
}

async fn count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM scarlett.event")
        .fetch_one(pool)
        .await
        .unwrap()
}

fn ev(
    kind: &str,
    phase: &str,
    at: &str,
    actor: Option<&str>,
) -> (String, String, String, Option<String>) {
    (
        kind.to_owned(),
        phase.to_owned(),
        at.to_owned(),
        actor.map(str::to_owned),
    )
}

fn run<'a>(id: &'a str) -> Run<'a> {
    Run {
        run_id: id,
        org_id: "org",
        factory_project_id: "p1",
        work_item_id: "w1",
        role: "build",
        attempt: 1,
    }
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_201_install_backfills_once_and_is_idempotent(pool: PgPool) {
    board(&pool).await;
    card(&pool, json!([
        { "stage": "intake", "enteredAt": "2026-12-13T00:00:00.000Z", "by": "lewis", "exitedAt": "2026-12-13T00:05:00.000Z", "exitedBy": "lewis" },
        { "stage": "triage", "enteredAt": "2026-12-13T00:05:00.000Z", "by": "lewis" }
    ])).await;

    assert_eq!(
        ensure_schema(&pool).await.unwrap(),
        Installed::Created { backfilled: 3 }
    );
    assert_eq!(
        ensure_schema(&pool).await.unwrap(),
        Installed::AlreadyPresent
    );
    assert_eq!(backfill_stage_moves(&pool).await.unwrap(), 0);
    assert_eq!(count(&pool).await, 3);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_202_a_new_card_records_its_stage_moves(pool: PgPool) {
    installed(&pool).await;
    let id = card(&pool, json!([
        { "stage": "intake", "enteredAt": "2026-12-13T00:00:00.000Z", "by": "lewis", "exitedAt": "2026-12-13T00:01:00.500Z", "exitedBy": "agent" },
        { "stage": "execute", "enteredAt": "2026-12-13T00:01:00.500Z", "by": "agent" }
    ])).await;

    assert_eq!(
        stage_events(&pool, &id).await,
        [
            ev(
                "stage_enter",
                "intake",
                "2026-12-13T00:00:00.000",
                Some("lewis")
            ),
            ev(
                "stage_enter",
                "execute",
                "2026-12-13T00:01:00.500",
                Some("agent")
            ),
            ev(
                "stage_exit",
                "intake",
                "2026-12-13T00:01:00.500",
                Some("agent")
            ),
        ]
    );
    let row = sqlx::query("SELECT org_id, factory_project_id, work_item_id, board FROM scarlett.event WHERE card_id = $1 LIMIT 1")
        .bind(&id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(row.get::<String, _>("org_id"), "org");
    assert_eq!(row.get::<String, _>("factory_project_id"), "p1");
    assert_eq!(row.get::<String, _>("work_item_id"), "w1");
    assert_eq!(row.get::<String, _>("board"), "work");
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_203_an_update_adds_only_the_new_moves(pool: PgPool) {
    installed(&pool).await;
    let first =
        json!([{ "stage": "intake", "enteredAt": "2026-12-13T00:00:00.000Z", "by": "lewis" }]);
    let id = card(&pool, first.clone()).await;
    assert_eq!(count(&pool).await, 1);

    let moved = json!([
        { "stage": "intake", "enteredAt": "2026-12-13T00:00:00.000Z", "by": "lewis", "exitedAt": "2026-12-13T02:00:00.000Z", "exitedBy": "lewis" },
        { "stage": "triage", "enteredAt": "2026-12-13T02:00:00.000Z", "by": "lewis" }
    ]);
    set_history(&pool, &id, moved.clone()).await;
    set_history(&pool, &id, moved).await;
    assert_eq!(count(&pool).await, 3);

    sqlx::query("UPDATE factory_board_items SET triage_type = 'bug' WHERE id = $1::uuid")
        .bind(&id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(count(&pool).await, 3);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_204_bad_history_never_blocks_a_card_write(pool: PgPool) {
    installed(&pool).await;
    let id = card(&pool, json!({ "not": "an array" })).await;
    assert_eq!(count(&pool).await, 0);

    set_history(
        &pool,
        &id,
        json!([
            "text",
            { "enteredAt": "2026-12-13T00:00:00.000Z" },
            { "stage": 7, "enteredAt": "2026-12-13T00:00:00.000Z" },
            { "stage": "intake", "enteredAt": "yesterday-ish" },
            { "stage": "triage", "enteredAt": "2026-12-13T01:00:00.000Z", "exitedAt": "soon" },
            { "stage": "execute", "enteredAt": "2026-12-13T02:00:00.000Z" }
        ]),
    )
    .await;
    assert_eq!(
        stage_events(&pool, &id).await,
        [
            ev("stage_enter", "triage", "2026-12-13T01:00:00.000", None),
            ev("stage_enter", "execute", "2026-12-13T02:00:00.000", None),
        ]
    );

    sqlx::query("DROP TABLE scarlett.event")
        .execute(&pool)
        .await
        .unwrap();
    set_history(
        &pool,
        &id,
        json!([{ "stage": "done", "enteredAt": "2026-12-13T03:00:00.000Z" }]),
    )
    .await;
    let stored: Value =
        sqlx::query_scalar("SELECT stage_history FROM factory_board_items WHERE id = $1::uuid")
            .bind(&id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(stored[0]["stage"], "done");
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_205_events_are_append_only(pool: PgPool) {
    installed(&pool).await;
    card(
        &pool,
        json!([{ "stage": "intake", "enteredAt": "2026-12-13T00:00:00.000Z" }]),
    )
    .await;
    for sql in [
        "UPDATE scarlett.event SET phase = 'other'",
        "DELETE FROM scarlett.event",
        "TRUNCATE scarlett.event",
    ] {
        let error = sqlx::query(sql).execute(&pool).await.unwrap_err();
        assert!(error.to_string().contains("append-only"), "{sql}: {error}");
    }
    assert_eq!(count(&pool).await, 1);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn activities_keep_their_work_item_across_roles_and_retries(pool: PgPool) {
    installed(&pool).await;
    for (id, role, attempt) in [
        ("contract-1", "contract", 1),
        ("build-1", "build", 1),
        ("review-1", "review", 1),
        ("build-2", "build", 2),
    ] {
        let activity = Run {
            run_id: id,
            role,
            attempt,
            ..run(id)
        };
        record_run_start(&pool, &activity, 1_797_210_000_000, None)
            .await
            .unwrap();
    }
    let rows: Vec<(String, String, String, String, String, i64)> = sqlx::query_as(
        "SELECT org_id, factory_project_id, work_item_id, run_id, role, attempt \
         FROM scarlett.event WHERE org_id = 'org' AND factory_project_id = 'p1' \
         AND work_item_id = 'w1' AND kind = 'run_start' ORDER BY run_id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows, [
        ("org", "p1", "w1", "build-1", "build", 1),
        ("org", "p1", "w1", "build-2", "build", 2),
        ("org", "p1", "w1", "contract-1", "contract", 1),
        ("org", "p1", "w1", "review-1", "review", 1),
    ].map(|(org, project, item, id, role, attempt)| (
        org.to_owned(), project.to_owned(), item.to_owned(), id.to_owned(), role.to_owned(), attempt,
    )));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_206_run_start_and_end_are_recorded_once(pool: PgPool) {
    installed(&pool).await;
    let r = run("factory-kickoff:k1:1");
    assert!(
        record_run_start(&pool, &r, 1_797_210_000_000, Some("openai/gpt"))
            .await
            .unwrap()
    );
    assert!(
        !record_run_start(&pool, &r, 1_797_210_000_500, None)
            .await
            .unwrap()
    );

    let end = RunEnd {
        outcome: RunOutcome::Error,
        failure: Some(FailureClass::ModelCapability),
        model: Some("openai/gpt"),
        usage: Some(Usage {
            tokens: Some(1200),
            cost_usd: Some(0.0125),
        }),
        allowance_spent: false,
    };
    assert!(
        record_run_end(&pool, &r, 1_797_210_060_000, &end)
            .await
            .unwrap()
    );
    assert!(
        !record_run_end(&pool, &r, 1_797_210_090_000, &end)
            .await
            .unwrap()
    );

    let rows = sqlx::query(
        "SELECT kind, run_id, role, attempt, outcome, failure_class, model, tokens, cost_usd::text AS cost, \
         extract(epoch FROM at)::bigint AS secs FROM scarlett.event ORDER BY id",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get::<String, _>("kind"), "run_start");
    assert_eq!(rows[0].get::<String, _>("run_id"), "factory-kickoff:k1:1");
    assert_eq!(rows[0].get::<String, _>("role"), "build");
    assert_eq!(rows[0].get::<i64, _>("attempt"), 1);
    assert_eq!(rows[0].get::<Option<String>, _>("outcome"), None);
    assert_eq!(rows[0].get::<i64, _>("secs"), 1_797_210_000);
    assert_eq!(rows[1].get::<String, _>("kind"), "run_end");
    assert_eq!(rows[1].get::<String, _>("outcome"), "error");
    assert_eq!(
        rows[1].get::<String, _>("failure_class"),
        "model_capability"
    );
    assert_eq!(rows[1].get::<i64, _>("tokens"), 1200);
    assert_eq!(rows[1].get::<String, _>("cost"), "0.012500");
    assert_eq!(rows[1].get::<i64, _>("secs"), 1_797_210_060);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn only_model_failures_since_the_last_finished_run_count_as_failed_tries(pool: PgPool) {
    installed(&pool).await;
    let at = 1_797_210_000_000;
    let end = |outcome, failure| RunEnd {
        outcome,
        failure,
        model: None,
        usage: None,
        allowance_spent: false,
    };
    let weak = end(RunOutcome::Error, Some(FailureClass::ModelCapability));
    let tries = async || {
        failed_tries(&pool, "org", "p1", "w1", "build")
            .await
            .unwrap()
    };
    assert_eq!(tries().await, 0);
    record_run_end(&pool, &run("r1"), at, &weak).await.unwrap();
    record_run_end(&pool, &run("r2"), at, &weak).await.unwrap();
    assert_eq!(tries().await, 2);

    for (index, class) in FailureClass::ALL
        .iter()
        .filter(|class| **class != FailureClass::ModelCapability)
        .enumerate()
    {
        let id = format!("other-class-{index}");
        record_run_end(&pool, &run(&id), at, &end(RunOutcome::Error, Some(*class)))
            .await
            .unwrap();
    }
    for other in [
        Run {
            org_id: "org2",
            ..run("other-org")
        },
        Run {
            factory_project_id: "p2",
            ..run("other-project")
        },
        Run {
            work_item_id: "w2",
            ..run("other-card")
        },
        Run {
            role: "review",
            ..run("other-role")
        },
    ] {
        record_run_end(&pool, &other, at, &weak).await.unwrap();
    }
    assert_eq!(tries().await, 2);

    record_run_end(&pool, &run("r3"), at, &end(RunOutcome::Complete, None))
        .await
        .unwrap();
    assert_eq!(tries().await, 0);
    record_run_end(&pool, &run("r4"), at, &weak).await.unwrap();
    assert_eq!(tries().await, 1);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_207_every_failure_class_fits_the_table(pool: PgPool) {
    installed(&pool).await;
    for (n, class) in FailureClass::ALL.iter().enumerate() {
        let id = format!("run-{n}");
        let end = RunEnd {
            outcome: RunOutcome::Error,
            failure: Some(*class),
            model: None,
            usage: None,
            allowance_spent: false,
        };
        assert!(
            record_run_end(&pool, &run(&id), 1_797_210_000_000, &end)
                .await
                .unwrap()
        );
    }
    assert_eq!(count(&pool).await, FailureClass::ALL.len() as i64);

    let error = sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, run_id, outcome, failure_class) \
         VALUES ('x', 'run_end', now(), 'org', 'p1', 'r', 'error', 'bad_luck')",
    )
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(error.to_string().contains("check constraint"), "{error}");
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn an_existing_event_table_is_upgraded_to_accept_unknown_run_ends(pool: PgPool) {
    installed(&pool).await;
    sqlx::raw_sql(
        "ALTER TABLE scarlett.event DROP CONSTRAINT event_outcome_check, \
         ADD CONSTRAINT event_outcome_check CHECK (outcome IN ('complete', 'error', 'interrupted'))",
    )
    .execute(&pool)
    .await
    .unwrap();
    let id = "factory-kickoff:k1:1";
    let mut tx = pool.begin().await.unwrap();
    assert!(
        audit_unknown_run_end(&mut tx, &run(id), 1_797_210_000_000)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();

    ensure_schema(&pool).await.unwrap();
    let mut tx = pool.begin().await.unwrap();
    audit_unknown_run_end(&mut tx, &run(id), 1_797_210_000_000)
        .await
        .unwrap();
    assert!(matches!(
        audit_unknown_run_end(&mut tx, &run(id), 1_797_210_000_000).await,
        Err(EventError::AuditConflict(_))
    ));
    tx.commit().await.unwrap();
    assert_eq!(count(&pool).await, 1);

    let error = sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, run_id, outcome) \
         VALUES ('x', 'run_end', now(), 'org', 'p1', 'r', 'lost')",
    )
    .execute(&pool)
    .await
    .unwrap_err();
    assert!(error.to_string().contains("event_outcome_check"), "{error}");
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn an_existing_event_table_is_upgraded_to_accept_run_events_and_publishes(pool: PgPool) {
    installed(&pool).await;
    sqlx::raw_sql(
        "ALTER TABLE scarlett.event DROP CONSTRAINT event_kind_check, DROP CONSTRAINT event_run_id_check, \
         ADD CONSTRAINT event_kind_check CHECK (kind IN ('stage_enter', 'stage_exit')), \
         ADD CONSTRAINT event_check3 CHECK ((kind IN ('run_start', 'run_end')) = (run_id IS NOT NULL))",
    )
    .execute(&pool)
    .await
    .unwrap();

    let publish = Publish {
        kind: "candidate_branch",
        repository: "https://example.invalid/r.git",
        branch: "scarlett/x",
        commit: "c1",
        tree: "t1",
    };
    let at = 1_797_210_000_000;
    let id = "factory-kickoff:legacy-kind:1";
    assert!(record_run_start(&pool, &run(id), at, None).await.is_err());
    assert!(
        record_publish(&pool, &run("r1"), at, &publish)
            .await
            .is_err()
    );

    ensure_schema(&pool).await.unwrap();
    ensure_schema(&pool).await.unwrap();
    assert!(record_run_start(&pool, &run(id), at, None).await.unwrap());
    assert!(record_run_start(&pool, &run("r1"), at, None).await.unwrap());
    assert!(
        record_publish(&pool, &run("r1"), at, &publish)
            .await
            .unwrap()
    );
    assert!(
        !record_publish(&pool, &run("r1"), at, &publish)
            .await
            .unwrap()
    );
    let commit: String =
        sqlx::query_scalar("SELECT detail->>'commit' FROM scarlett.event WHERE kind = 'publish'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(commit, "c1");
    assert_eq!(count(&pool).await, 3);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_208_invalid_run_ends_are_refused_before_the_database(pool: PgPool) {
    installed(&pool).await;
    let end = RunEnd {
        outcome: RunOutcome::Complete,
        failure: Some(FailureClass::FlakyTest),
        model: None,
        usage: None,
        allowance_spent: false,
    };
    assert!(matches!(
        record_run_end(&pool, &run("r1"), 1_797_210_000_000, &end).await,
        Err(EventError::FailureWithoutError)
    ));
    assert!(matches!(
        record_run_start(&pool, &run("r1"), i64::MAX, None).await,
        Err(EventError::InvalidTime(_))
    ));
    assert_eq!(count(&pool).await, 0);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn a_cost_the_event_store_cannot_hold_is_refused_before_anything_is_saved(pool: PgPool) {
    installed(&pool).await;
    let at = 1_797_210_000_000;
    for cost in [f64::INFINITY, 100_000_000.0, 99_999_999.999_999_9] {
        let end = RunEnd {
            outcome: RunOutcome::Complete,
            failure: None,
            model: None,
            usage: Some(Usage {
                tokens: Some(1),
                cost_usd: Some(cost),
            }),
            allowance_spent: false,
        };
        let mut tx = pool.begin().await.unwrap();
        assert!(
            matches!(
                save_run_completion(&mut tx, "r1", "owner", at, &end).await,
                Err(EventError::UnstorableCost)
            ),
            "a receipt was accepted for {cost}"
        );
        tx.commit().await.unwrap();
        assert!(matches!(
            record_run_end(&pool, &run("r1"), at, &end).await,
            Err(EventError::UnstorableCost)
        ));
    }
    let receipts: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett.kickoff_completion")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(receipts, 0);

    let end = RunEnd {
        outcome: RunOutcome::Complete,
        failure: None,
        model: None,
        usage: Some(Usage {
            tokens: None,
            cost_usd: Some(99_999_999.999_999),
        }),
        allowance_spent: false,
    };
    assert!(record_run_end(&pool, &run("r1"), at, &end).await.unwrap());
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn stay_times_that_are_not_dates_never_reach_the_append_only_log(pool: PgPool) {
    installed(&pool).await;
    let id = card(
        &pool,
        json!([
            {"stage": "a", "enteredAt": "-infinity"},
            {"stage": "b", "enteredAt": "infinity"},
            {"stage": "c", "enteredAt": "now"},
            {"stage": "d", "enteredAt": "yesterday", "exitedAt": "tomorrow"},
            {"stage": "e", "enteredAt": "2026-12-01T10:00:00Z", "exitedAt": "infinity"},
            {"stage": "f", "enteredAt": "2026-12-01t11:00:00+02:00"}
        ]),
    )
    .await;
    assert_eq!(
        stage_events(&pool, &id).await,
        vec![
            ev("stage_enter", "f", "2026-12-01T09:00:00.000", None),
            ev("stage_enter", "e", "2026-12-01T10:00:00.000", None),
        ]
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn a_fresh_database_gets_every_table_the_run_settlement_writes(pool: PgPool) {
    installed(&pool).await;
    ensure_schema(&pool).await.unwrap();
    for table in [
        "kickoff_completion",
        "kickoff_completion_telemetry",
        "kickoff_telemetry_drain",
        "event",
    ] {
        let present: bool = sqlx::query_scalar("SELECT to_regclass('scarlett.' || $1) IS NOT NULL")
            .bind(table)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(present, "scarlett.{table} was not created");
    }
}
