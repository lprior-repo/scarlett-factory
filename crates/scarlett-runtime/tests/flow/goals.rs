#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use chrono::DateTime;
use scarlett_core::goals::CardPublishes;
use scarlett_runtime::events::{Publish, Run, record_publish, record_run_start};
use scarlett_runtime::goals::{GoalReadError, card_publishes, report};
use serde_json::json;
use sqlx::PgPool;

const T: i64 = 1_797_120_000_000;

async fn schema(pool: &PgPool) {
    for sql in [
        include_str!("fixtures/schema.sql"),
        include_str!("../../src/events/schema.sql"),
        "CREATE TABLE audit_events (org_id text, actor_type text, targets jsonb, occurred_at timestamptz)",
    ] {
        sqlx::raw_sql(sql).execute(pool).await.unwrap();
    }
}

fn run<'a>(run_id: &'a str, project: &'a str, card: &'a str) -> Run<'a> {
    Run {
        run_id,
        org_id: "org",
        factory_project_id: project,
        work_item_id: card,
        role: "work",
        attempt: 1,
    }
}

async fn start(pool: &PgPool, id: &str, card: &str, at_ms: i64) {
    assert!(
        record_run_start(pool, &run(id, "p1", card), at_ms, None)
            .await
            .unwrap()
    );
}

async fn publish(pool: &PgPool, id: &str, card: &str, at_ms: i64) {
    let publish = Publish {
        kind: "candidate_branch",
        repository: "r",
        branch: "b",
        commit: "c",
        tree: "t",
    };
    assert!(
        record_publish(pool, &run(id, "p1", card), at_ms, &publish)
            .await
            .unwrap()
    );
}

async fn act(pool: &PgPool, actor: &str, card: &str, at_ms: i64) {
    sqlx::query(
        "INSERT INTO audit_events VALUES ('org', $1, $2, to_timestamp($3::bigint / 1000.0))",
    )
    .bind(actor)
    .bind(json!([{"type": "work_item", "id": card, "name": "Card"}]))
    .bind(at_ms)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn only_cards_published_without_a_person_count(pool: PgPool) {
    schema(&pool).await;
    // Approved before its first run, moved by its agent, and closed by a person
    // after the publish: none of that is help. The second publish changes nothing.
    act(&pool, "human", "clean", T).await;
    start(&pool, "clean-1", "clean", T + 1).await;
    start(&pool, "clean-2", "clean", T + 10).await;
    act(&pool, "agent", "clean", T + 15).await;
    publish(&pool, "clean-2", "clean", T + 20).await;
    act(&pool, "human", "clean", T + 21).await;
    publish(&pool, "clean-3", "clean", T + 30).await;
    // Retried by a person before it published.
    start(&pool, "helped-1", "helped", T).await;
    act(&pool, "human", "helped", T + 5).await;
    publish(&pool, "helped-1", "helped", T + 10).await;
    // Started and never published.
    start(&pool, "lost-1", "lost", T).await;
    // First started before the goal, so it is left out even though it ran again.
    start(&pool, "early-1", "early", T - 1).await;
    start(&pool, "early-2", "early", T + 1).await;
    publish(&pool, "early-2", "early", T + 2).await;
    // Another project.
    record_run_start(&pool, &run("other", "p2", "other"), T, None)
        .await
        .unwrap();

    let since = DateTime::from_timestamp_millis(T).unwrap();
    assert_eq!(
        card_publishes(&pool, "org", "p1", since, None)
            .await
            .unwrap(),
        CardPublishes {
            started: 3,
            published: 2,
            unaided: 1
        }
    );
    // Just before the clean card published, only the helped one had.
    let until = DateTime::from_timestamp_millis(T + 20);
    assert_eq!(
        card_publishes(&pool, "org", "p1", since, until)
            .await
            .unwrap(),
        CardPublishes {
            started: 3,
            published: 1,
            unaided: 0
        }
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn a_goal_reports_its_value_and_follows_edits_to_the_file(pool: PgPool) {
    schema(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("goals.json");
    let write = |target: u32| {
        let body = json!({"objectives": [{
            "id": "o1", "factory_project_id": "p1", "title": "Publish",
            "since": DateTime::from_timestamp_millis(T).unwrap(),
            "key_results": [{"id": "k1", "metric": "cards_published_unaided", "target_percent": target}]
        }]});
        std::fs::write(&path, body.to_string()).unwrap();
    };
    assert!(matches!(
        report(&pool, &path, "org", "p1").await,
        Err(GoalReadError::File(_))
    ));
    write(80);
    let first = report(&pool, &path, "org", "p1").await.unwrap();
    assert_eq!(first.goals[0].key_results[0].current_percent, None);
    assert!(
        report(&pool, &path, "org", "p2")
            .await
            .unwrap()
            .goals
            .is_empty()
    );

    start(&pool, "r1", "c1", T).await;
    start(&pool, "r2", "c2", T).await;
    publish(&pool, "r1", "c1", T + 1).await;
    write(50);
    let result = &report(&pool, &path, "org", "p1").await.unwrap().goals[0].key_results[0];
    assert_eq!(
        (result.current_percent, result.target_percent),
        (Some(50.0), 50.0)
    );
    write(0);
    assert!(matches!(
        report(&pool, &path, "org", "p1").await,
        Err(GoalReadError::Goals(_))
    ));
}
