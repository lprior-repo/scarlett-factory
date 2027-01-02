#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use chrono::DateTime;
use scarlett_core::goals::CardPublishes;
use scarlett_runtime::events::{Publish, Run, record_publish, record_run_start};
use scarlett_runtime::goals::{GoalReadError, card_publishes, report};
use serde_json::json;
use sqlx::PgPool;

const T: i64 = 1_797_120_000_000;

#[path = "goals/assessment.rs"]
mod assessment;
#[path = "goals/direction.rs"]
mod direction;
#[path = "goals/outcome_samples.rs"]
mod outcome_samples;
#[path = "goals/improvement.rs"]
mod improvement;
#[path = "goals/candidates.rs"]
mod candidates;
#[path = "goals/rust_quality.rs"]
mod rust_quality;
#[path = "goals/variants.rs"]
mod variants;

async fn schema(pool: &PgPool) {
    for sql in [
        include_str!("fixtures/schema.sql"),
        include_str!("../../src/events/schema.sql"),
        "CREATE TABLE audit_events (org_id text, factory_project_id text, actor_type text, targets jsonb, occurred_at timestamptz)",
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

async fn end(pool: &PgPool, id: &str, card: &str, at_ms: i64, outcome: &str) {
    sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, work_item_id, run_id, role, attempt, outcome) \
         VALUES ('end:' || $1, 'run_end', to_timestamp($2::bigint / 1000.0), 'org', 'p1', $3, $1, 'work', 1, $4)",
    )
    .bind(id)
    .bind(at_ms)
    .bind(card)
    .bind(outcome)
    .execute(pool)
    .await
    .unwrap();
}

async fn act(pool: &PgPool, actor: &str, card: &str, at_ms: i64) {
    sqlx::query(
        "INSERT INTO audit_events VALUES ('org', 'p1', $1, $2, to_timestamp($3::bigint / 1000.0))",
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
    end(&pool, "clean-2", "clean", T + 20, "complete").await;
    act(&pool, "human", "clean", T + 21).await;
    publish(&pool, "clean-3", "clean", T + 30).await;
    // Retried by a person before it published.
    start(&pool, "helped-1", "helped", T).await;
    act(&pool, "human", "helped", T + 5).await;
    publish(&pool, "helped-1", "helped", T + 10).await;
    end(&pool, "helped-1", "helped", T + 10, "complete").await;
    // Started and never published.
    start(&pool, "lost-1", "lost", T).await;
    // First started before the goal, so it is left out even though it ran again.
    start(&pool, "early-1", "early", T - 1).await;
    start(&pool, "early-2", "early", T + 1).await;
    publish(&pool, "early-2", "early", T + 2).await;
    end(&pool, "early-2", "early", T + 2, "complete").await;
    // Another project.
    record_run_start(&pool, &run("other", "p2", "other"), T, None)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO audit_events VALUES ('org', 'p2', 'human', $1, to_timestamp($2::bigint / 1000.0))",
    )
    .bind(json!([{"type": "work_item", "id": "clean", "name": "Card"}]))
    .bind(T + 15)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, run_id, role, attempt) \
         VALUES ('missing-card:start', 'run_start', to_timestamp($1::bigint / 1000.0), 'org', 'p1', 'missing-card', 'work', 1), \
                ('missing-card:publish', 'publish', to_timestamp(($1 + 1)::bigint / 1000.0), 'org', 'p1', 'missing-card', 'work', 1)",
    )
    .bind(T)
    .execute(&pool)
    .await
    .unwrap();
    start(&pool, "future", "future", T + 10_000_000_000).await;
    publish(&pool, "future", "future", T + 10_000_000_001).await;
    end(&pool, "future", "future", T + 10_000_000_002, "complete").await;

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
async fn a_publish_counts_only_once_its_run_has_a_recorded_end(pool: PgPool) {
    schema(&pool).await;
    // A publish whose run never ended counts as a failure.
    start(&pool, "missing", "missing", T).await;
    publish(&pool, "missing", "missing", T + 1).await;
    // A recorded end counts even when its recorded outcome is not complete.
    for (id, outcome) in [
        ("errored", "error"),
        ("unknown", "unknown"),
        ("interrupted", "interrupted"),
    ] {
        start(&pool, id, id, T).await;
        publish(&pool, id, id, T + 1).await;
        end(&pool, id, id, T + 2, outcome).await;
    }
    // A retry can supply the recorded end that the first publish lacked.
    start(&pool, "retry-a", "retried", T).await;
    publish(&pool, "retry-a", "retried", T + 1).await;
    start(&pool, "retry-b", "retried", T + 1).await;
    publish(&pool, "retry-b", "retried", T + 5).await;
    end(&pool, "retry-b", "retried", T + 5, "complete").await;
    publish(&pool, "prestart-a", "prestart", T - 1).await;
    end(&pool, "prestart-a", "prestart", T - 1, "complete").await;
    start(&pool, "prestart-b", "prestart", T).await;
    act(&pool, "human", "prestart", T + 1).await;
    publish(&pool, "prestart-b", "prestart", T + 2).await;
    end(&pool, "prestart-b", "prestart", T + 2, "complete").await;
    // The same run id ending in another project must not complete this publish.
    start(&pool, "cross", "cross", T).await;
    publish(&pool, "cross", "cross", T + 1).await;
    sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, work_item_id, run_id, role, attempt, outcome) \
         VALUES ('other:end:cross', 'run_end', to_timestamp($1::bigint / 1000.0), 'org', 'p2', 'cross', 'cross', 'work', 1, 'complete')",
    )
    .bind(T + 2)
    .execute(&pool)
    .await
    .unwrap();
    // The same run id ending for another card must not complete this publish.
    start(&pool, "wrong-card", "wrong-card", T).await;
    publish(&pool, "wrong-card", "wrong-card", T + 1).await;
    end(&pool, "wrong-card", "another-card", T + 2, "complete").await;
    // A recorded end before its publish does not complete the publish.
    start(&pool, "early-end", "early-end", T).await;
    end(&pool, "early-end", "early-end", T + 1, "complete").await;
    publish(&pool, "early-end", "early-end", T + 2).await;

    let since = DateTime::from_timestamp_millis(T).unwrap();
    assert_eq!(
        card_publishes(&pool, "org", "p1", since, None)
            .await
            .unwrap(),
        CardPublishes {
            started: 9,
            published: 5,
            unaided: 4
        }
    );
    // The publish is only complete once its run_end is before the cutoff.
    let before_end = DateTime::from_timestamp_millis(T + 5);
    assert_eq!(
        card_publishes(&pool, "org", "p1", since, before_end)
            .await
            .unwrap(),
        CardPublishes {
            started: 9,
            published: 4,
            unaided: 3
        }
    );
    let after_end = DateTime::from_timestamp_millis(T + 6);
    assert_eq!(
        card_publishes(&pool, "org", "p1", since, after_end)
            .await
            .unwrap(),
        CardPublishes {
            started: 9,
            published: 5,
            unaided: 4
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
            "domain": "incubation",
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
    let goal = &first.goals[0];
    assert_eq!(goal.domain, scarlett_core::goals::Domain::Incubation);
    let planning = goal.planning.as_ref().expect("incubation has weekly planning targets");
    assert_eq!(planning.cycle, scarlett_core::goals::PlanningCycle::Weekly);
    assert_eq!((planning.planned_share_min_percent, planning.planned_share_max_percent), (40, 60));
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
    end(&pool, "r1", "c1", T + 1, "complete").await;
    write(50);
    let result = &report(&pool, &path, "org", "p1").await.unwrap().goals[0].key_results[0];
    assert_eq!(
        (result.current_percent, result.target_percent),
        (Some(50.0), Some(50.0))
    );
    write(0);
    assert!(matches!(
        report(&pool, &path, "org", "p1").await,
        Err(GoalReadError::Goals(_))
    ));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn leading_indicator_reports_scoped_run_evidence_alongside_delivery(pool: PgPool) {
    schema(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("goals.json");
    let config = json!({"objectives": [{
        "id": "delivery", "factory_project_id": "p1", "title": "Delivery",
        "since": DateTime::from_timestamp_millis(T).unwrap(), "domain": "core",
        "key_results": [
            {"id": "publish", "metric": "cards_published_unaided", "target_percent": 80},
            {"id": "runs", "metric": "run_success", "target_percent": 90, "leads_to": "publish"}
        ]
    }]});
    std::fs::write(&path, config.to_string()).unwrap();
    start(&pool, "r1", "c1", T).await;
    start(&pool, "r2", "c1", T + 1).await;
    start(&pool, "r3", "c2", T + 1).await;
    end(&pool, "r1", "c1", T + 2, "error").await;
    end(&pool, "r2", "c1", T + 3, "complete").await;
    end(&pool, "before", "old", T - 1, "complete").await;
    sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, work_item_id, run_id, role, attempt, outcome) \
         VALUES ('end:foreign-project', 'run_end', to_timestamp($1::bigint / 1000.0), 'org', 'p2', 'c1', 'foreign-project', 'work', 1, 'complete'), \
                ('end:foreign-org', 'run_end', to_timestamp($1::bigint / 1000.0), 'another', 'p1', 'c1', 'foreign-org', 'work', 1, 'complete')",
    )
    .bind(T + 3)
    .execute(&pool)
    .await
    .unwrap();
    let body = serde_json::to_value(report(&pool, &path, "org", "p1").await.unwrap()).unwrap();
    let results = &body["goals"][0]["keyResults"];
    assert_eq!(results[0]["cards"], json!({"started": 2, "published": 0, "unaided": 0}));
    assert_eq!(results[0]["currentPercent"], 0.0);
    assert_eq!(results[1]["leadsTo"], "publish");
    assert_eq!(results[1]["runs"], json!({"finished": 2, "successful": 1}));
    assert_eq!(results[1]["currentPercent"], 50.0);
    assert!(results[1].get("cards").is_none());
}
