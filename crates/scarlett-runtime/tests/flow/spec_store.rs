#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
use scarlett_core::flow::*;
use scarlett_runtime::flow::*;
use sqlx::PgPool;

async fn schema(pool: &PgPool) {
    for sql in [
        include_str!("fixtures/schema.sql"),
        include_str!("../../src/events/schema.sql"),
    ] {
        sqlx::raw_sql(sql).execute(pool).await.unwrap();
    }
}

async fn run_event(
    pool: &PgPool,
    project: &str,
    run: &str,
    card: &str,
    at_ms: i64,
    end: Option<&str>,
) {
    run_event_scoped(pool, "org", project, run, Some(card), at_ms, end).await;
}

async fn run_event_scoped(
    pool: &PgPool,
    org: &str,
    project: &str,
    run: &str,
    card: Option<&str>,
    at_ms: i64,
    end: Option<&str>,
) {
    let kind = if end.is_some() {
        "run_end"
    } else {
        "run_start"
    };
    sqlx::query(
         "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, work_item_id, run_id, outcome) \
         VALUES ($1 || $2 || $3::text, $2, to_timestamp($3::bigint / 1000.0), $4, $5, $6, $1, $7)",
    )
    .bind(run).bind(kind).bind(at_ms).bind(org).bind(project).bind(card).bind(end)
    .execute(pool).await.unwrap();
}

async fn tracked_run(pool: &PgPool, run: &str, closed_ms: Option<i64>) {
    sqlx::query("INSERT INTO factory_open_runs (kickoff_id, closed_at) VALUES ($1, $2)")
        .bind(run)
        .bind(closed_ms)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn run_end_matching_is_scoped_and_deduplicated(pool: PgPool) {
    schema(&pool).await;
    let t = 1_797_120_000_000;
    run_event(&pool, "p1", "same", "c1", t, None).await;
    run_event_scoped(
        &pool,
        "org",
        "p2",
        "same",
        Some("c1"),
        t + 100,
        Some("error"),
    )
    .await;
    run_event_scoped(
        &pool,
        "other",
        "p1",
        "same",
        Some("c1"),
        t + 200,
        Some("error"),
    )
    .await;
    run_event_scoped(
        &pool,
        "org",
        "p1",
        "same",
        Some("c2"),
        t + 300,
        Some("error"),
    )
    .await;
    run_event(&pool, "p1", "same", "c1", t - 1_000, Some("complete")).await;
    run_event_scoped(
        &pool,
        "org",
        "p1",
        "same",
        Some("c1"),
        t + 1_000,
        Some("error"),
    )
    .await;
    run_event(&pool, "p1", "same", "c1", t + 2_000, Some("complete")).await;

    run_event(&pool, "p1", "legacy", "c3", t + 10_000, None).await;
    run_event_scoped(
        &pool,
        "org",
        "p1",
        "legacy",
        None,
        t + 11_000,
        Some("unknown"),
    )
    .await;

    let runs = load(&pool, "org", "p1").await.unwrap().runs;
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].card_id, "c1");
    assert_eq!(
        runs[0].end,
        RunEnd::At {
            ended_ms: t + 1_000,
            outcome: RunOutcome::Error
        }
    );
    assert_eq!(runs[1].card_id, "c3");
    assert_eq!(
        runs[1].end,
        RunEnd::At {
            ended_ms: t + 11_000,
            outcome: RunOutcome::Unknown
        }
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn every_started_run_is_loaded_with_the_best_known_end(pool: PgPool) {
    schema(&pool).await;
    let t = 1_797_120_000_000;
    for (run, card) in [
        ("ok", "c1"),
        ("closed", "c1"),
        ("open", "c2"),
        ("lost", "c2"),
    ] {
        run_event(&pool, "p1", run, card, t, None).await;
    }
    run_event(&pool, "p2", "elsewhere", "c3", t, None).await;
    run_event(&pool, "p1", "ok", "c1", t + 1500, Some("complete")).await;
    tracked_run(&pool, "ok", Some(t + 9000)).await;
    tracked_run(&pool, "closed", Some(t + 2500)).await;
    tracked_run(&pool, "open", None).await;

    let runs: Vec<(String, i64, RunEnd)> = load(&pool, "org", "p1")
        .await
        .unwrap()
        .runs
        .into_iter()
        .map(|r| (r.card_id, r.started_ms, r.end))
        .collect();
    let at = |ended_ms, outcome| RunEnd::At { ended_ms, outcome };
    assert_eq!(
        runs,
        [
            ("c1".to_owned(), t, at(t + 1500, RunOutcome::Complete)),
            ("c1".to_owned(), t, at(t + 2500, RunOutcome::Unknown)),
            ("c2".to_owned(), t, RunEnd::Open),
            ("c2".to_owned(), t, RunEnd::Lost),
        ]
    );
}

async fn phase(pool: &PgPool, project: &str, board: &str, key: &str, position: i32, kind: &str) {
    sqlx::query(
        "INSERT INTO factory_board_phases (id, org_id, factory_project_id, board_key, phase_key, \"position\", name, kind) \
         VALUES (gen_random_uuid(), 'org', $1, $2, $3, $4, $3, $5)",
    )
    .bind(project).bind(board).bind(key).bind(position).bind(kind)
    .execute(pool).await.unwrap();
}

async fn item(
    pool: &PgPool,
    project: &str,
    board: Option<&str>,
    triage: Option<&str>,
    history: serde_json::Value,
) -> String {
    sqlx::query_scalar(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, triage_type, board, stages, \
         stage_history, sessions, created_by, created_at, updated_at) \
         VALUES (gen_random_uuid(), 'org', $1, 'w', $2, $3, '[]', $4, '{}', 't', now(), now()) RETURNING id::text",
    )
    .bind(project).bind(triage).bind(board).bind(history)
    .fetch_one(pool).await.unwrap()
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_107_reads_boards_and_cards_for_one_project(pool: PgPool) {
    schema(&pool).await;
    phase(&pool, "p1", "work", "build", 1, "working").await;
    phase(&pool, "p1", "work", "queue", 0, "resting").await;
    phase(&pool, "p1", "work", "shipped", 2, "terminal").await;
    phase(&pool, "p1", "work", "odd", 3, "mystery").await;
    phase(&pool, "p2", "work", "elsewhere", 0, "resting").await;
    let id = item(&pool, "p1", None, Some("bug"), serde_json::json!([
        { "stage": "queue", "enteredAt": "2026-12-13T00:00:00.000Z", "by": "t", "exitedAt": "2026-12-13T00:01:00.500Z", "exitedBy": "t" },
        { "stage": "build", "enteredAt": "2026-12-13T00:01:00.500Z", "by": "t" }
    ])).await;
    item(&pool, "p2", None, None, serde_json::json!([])).await;

    let loaded = load(&pool, "org", "p1").await.unwrap();
    assert_eq!(loaded.boards.len(), 1);
    let keys: Vec<(&str, PhaseKind)> = loaded.boards[0]
        .phases
        .iter()
        .map(|p| (p.key.as_str(), p.kind))
        .collect();
    assert_eq!(
        keys,
        [
            ("queue", PhaseKind::Resting),
            ("build", PhaseKind::Working),
            ("shipped", PhaseKind::Terminal)
        ]
    );
    assert_eq!(
        loaded.cards,
        vec![Card {
            id,
            board: "work".to_owned(),
            kind: Some("bug".to_owned()),
            history: vec![
                Stay {
                    stage: "queue".to_owned(),
                    entered_ms: 1_797_120_000_000,
                    exited_ms: Some(1_797_120_060_500)
                },
                Stay {
                    stage: "build".to_owned(),
                    entered_ms: 1_797_120_060_500,
                    exited_ms: None
                },
            ],
        }]
    );
    assert!(loaded.malformed.is_empty());
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_107_skips_tombstones_and_lists_malformed_cards(pool: PgPool) {
    schema(&pool).await;
    let dead = item(&pool, "p1", None, None, serde_json::json!([])).await;
    sqlx::query("INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id) VALUES ($1::uuid, 'other', 'p1'), ($1::uuid, 'org', 'other'), ($1::uuid, 'org', 'p1')")
        .bind(&dead).execute(&pool).await.unwrap();
    let mismatch = item(&pool, "p1", None, None, serde_json::json!([])).await;
    sqlx::query("INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id) VALUES ($1::uuid, 'other', 'other')")
        .bind(&mismatch).execute(&pool).await.unwrap();
    let bad_shape = item(
        &pool,
        "p1",
        None,
        None,
        serde_json::json!({ "stage": "intake" }),
    )
    .await;
    let bad_time = item(
        &pool,
        "p1",
        None,
        None,
        serde_json::json!([{ "stage": "intake", "enteredAt": "yesterday" }]),
    )
    .await;
    let good = item(&pool, "p1", Some("work"), None, serde_json::json!([])).await;

    let loaded = load(&pool, "org", "p1").await.unwrap();
    assert_eq!(
        loaded
            .cards
            .iter()
            .map(|c| c.id.clone())
            .collect::<Vec<_>>(),
        {
            let mut ids = vec![good, mismatch];
            ids.sort();
            ids
        }
    );
    let mut expected = vec![bad_shape, bad_time];
    expected.sort();
    let mut malformed = loaded.malformed.clone();
    malformed.sort();
    assert_eq!(malformed, expected);
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn spec_107_project_without_stored_phases_uses_the_work_board(pool: PgPool) {
    schema(&pool).await;
    let loaded = load(&pool, "org", "empty").await.unwrap();
    assert_eq!(loaded.boards, vec![work_board()]);
    assert_eq!(work_board().completed_phase(), Some("done"));
    assert_eq!(work_board().phases.len(), 7);
}

#[tokio::test]
async fn spec_108_unreachable_database_hides_the_password() {
    let err = connect("postgres://factory:sekrit@127.0.0.1:1/factory")
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "database unreachable at 127.0.0.1:1/factory"
    );
    assert!(!format!("{err:?}").contains("sekrit"));
}

#[tokio::test]
async fn spec_108_ambiguous_or_broken_urls_are_rejected_without_echo() {
    for url in [
        "postgres://factory:/sekrit@localhost:5432/factory",
        "postgres://factory:12/sekrit@localhost:5432/factory",
        "postgres://factory:12?sekrit@localhost/factory",
        "postgres://postgres:/sekrit@postgres:5432/factory",
        "postgres://postgres:12?sekrit@postgres/factory",
        "postgres://postgres:12#sekrit@postgres/factory",
        "not a url sekrit",
    ] {
        let err = connect(url).await.unwrap_err();
        assert!(matches!(err, StoreError::InvalidUrl), "{url}");
        assert!(!err.to_string().contains("sekrit") && !format!("{err:?}").contains("sekrit"));
    }
}

#[tokio::test]
async fn spec_108_host_case_and_ipv6_are_not_rejected() {
    for url in [
        "postgres://factory:sekrit@LocalHost:1/factory",
        "postgres://factory:sekrit@[::1]:1/factory",
    ] {
        let err = connect(url).await.unwrap_err();
        assert!(
            matches!(err, StoreError::Unavailable { .. }),
            "{url}: {err}"
        );
    }
}

#[tokio::test]
#[ignore = "needs DATABASE_URL"]
async fn spec_107_connections_are_read_only() {
    let pool = connect(&std::env::var("DATABASE_URL").unwrap())
        .await
        .unwrap();
    let mode: String = sqlx::query_scalar("SHOW default_transaction_read_only")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(mode, "on");
}
