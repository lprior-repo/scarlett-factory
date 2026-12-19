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
    sqlx::raw_sql(include_str!("fixtures/schema.sql"))
        .execute(pool)
        .await
        .unwrap();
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
    sqlx::query("INSERT INTO factory_board_item_tombstones (id, org_id, factory_project_id) VALUES ($1::uuid, 'org', 'p1')")
        .bind(&dead).execute(&pool).await.unwrap();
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
        vec![good]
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
