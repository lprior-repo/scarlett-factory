#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use scarlett_core::daily::{DailyReport, Failure, Signal};
use scarlett_runtime::daily::{DailyError, report};
use scarlett_runtime::events::{Publish, Run, record_publish, record_run_start};
use serde_json::json;
use sqlx::PgPool;

mod bet_activity;
mod fast_signals;
mod goal_flow;
mod monthly_costs;
mod plan_and_capacity;
mod review_periods;
mod station_failures;

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn quality_has_separate_clause_verdicts_and_priorities(pool: PgPool) -> Result<(), Box<dyn std::error::Error>> {
    schema(&pool).await;
    sqlx::raw_sql("INSERT INTO factory_gate_observations
        (org_id,project_id,task_id,generation,worker_id,request_id,repository,package,sensor,clause,passed,level,measured_at)
        SELECT 'org','p1','00000000-0000-0000-0000-000000000001',1,'worker',gen_random_uuid(),'repo','pkg',sensor,clause,passed,level,'2026-12-23T10:00:00Z'
        FROM (VALUES ('example','001',true,'tested'),('property','001',true,'property_tested'),('failure','002',false,NULL)) r(sensor,clause,passed,level);
        INSERT INTO factory_quality_priority_claims
        (org_id,factory_project_id,decision_id,generation,priority_class,queued_at,claimed_at,preempted_at)
        VALUES ('org','p1',gen_random_uuid(),1,'speculative','2026-12-23T09:59:58Z','2026-12-23T10:00:00Z','2026-12-23T10:00:01Z')")
        .execute(&pool).await?;
    let quality = read(&pool,None,None).await?.quality;
    let value = serde_json::to_value(quality)?;
    assert_eq!(value["evidence"][0]["clause"],"001");
    assert_eq!(value["evidence"][0]["level"],"property_tested");
    assert_eq!(value["evidence"][1]["clause"],"002");
    assert!(value["evidence"][1]["level"].is_null());
    assert_eq!(value["priority"][0]["waitMs"],2000);
    assert_eq!(value["priority"][0]["preemptions"],1);
    Ok(())
}

fn at(text: &str) -> DateTime<Utc> {
    text.parse().unwrap()
}

fn day(text: &str) -> NaiveDate {
    text.parse().unwrap()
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

async fn schema(pool: &PgPool) {
    for sql in [
        include_str!("fixtures/schema.sql"),
        include_str!("../../src/events/schema.sql"),
        include_str!("../../../../migrations/0513-goal-assessment-history.sql"),
        include_str!("../../../../migrations/0515-improvement-decisions.sql"),
        include_str!("../../../../migrations/0521-improvement-comparison.sql"),
        include_str!("../../../../migrations/0517-goal-bet-verdicts.sql"),
        include_str!("../../../../migrations/0574-partial-bet-verdict.sql"),
        include_str!("../../../../migrations/0518-accepted-outcomes.sql"),
        include_str!("../../../../migrations/0547-work-item-landings.sql"),
        include_str!("../../../../migrations/0554-landing-capacity-dimensions.sql"),
        include_str!("../../../../migrations/0632-routing-landings.sql"),
        include_str!("../../../../migrations/0540-post-merge-checks.sql"),
        include_str!("../../../../migrations/0563-learning-stations.sql"),
        include_str!("../../../../migrations/0572-station-learning-inputs.sql"),
        include_str!("../../../../migrations/0600-outcome-check-order.sql"),
        include_str!("../../../../migrations/0601-outcome-check-evidence.sql"),
        include_str!("../../../../migrations/0602-outcome-cost.sql"),
        include_str!("../../../../migrations/0603-outcome-verdict.sql"),
        include_str!("../../../../migrations/0604-outcome-link-index.sql"),
        "CREATE TABLE factory_pending_starts (id uuid PRIMARY KEY, org_id text, factory_project_id text)",
        "CREATE TABLE factory_run_bindings (org_id text, factory_project_id text, work_item_id text, status text, created_at timestamptz, revoked_at timestamptz)",
        include_str!("../../../../migrations/verification-rejections.sql"),
        include_str!("../../../../migrations/0512-verification-holdout-misses.sql"),
        include_str!("../../../../migrations/0582-station-escalations.sql"),
        include_str!("../../../../migrations/0610-delivery-gates.sql"),
        include_str!("../../../../migrations/0645-quality-actions.sql"),
        include_str!("../../../../migrations/0646-quality-evidence.sql"),
        include_str!("../../../../migrations/0647-quality-escapes.sql"),
        include_str!("../../../../migrations/0648-quality-authority.sql"),
        include_str!("../../../../migrations/0649-quality-priority.sql"),
        include_str!("../../../../migrations/0451-cost-controls.sql"),
        include_str!("../../../../migrations/0463-agent-call-costs.sql"),
        include_str!("../../../../migrations/0560-budget-revisions.sql"),
        include_str!("../../../../migrations/factory-publication-receipts.sql"),
        include_str!("../../../../migrations/0557-trusted-trial-outcomes.sql"),
        include_str!("../../../../migrations/0522-goal-outcome-samples.sql"),
        include_str!("../../../../migrations/0535-outcome-sample-attribution.sql"),
        include_str!("../../../../migrations/factory-work-item-funding.sql"),
        "CREATE TABLE audit_events (org_id text, factory_project_id text, actor_type text, targets jsonb, occurred_at timestamptz)",
    ] {
        sqlx::raw_sql(sql).execute(pool).await.unwrap();
    }
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn weekly_near_misses_are_project_scoped_and_flag_repeated_clauses(pool: PgPool) {
    schema(&pool).await;
    let task = uuid::Uuid::new_v4();
    let other = uuid::Uuid::new_v4();
    sqlx::query("INSERT INTO factory_pending_starts VALUES ($1, 'org', 'p1'), ($2, 'org', 'p2')")
        .bind(task).bind(other).execute(&pool).await.unwrap();
    for (owner, generation, clause, timestamp) in [
        (task, 1_i64, "bounds", "2026-12-21T12:00:00Z"),
        (task, 2, "bounds", "2026-12-22T12:00:00Z"),
        (task, 3, "identity", "2026-12-22T13:00:00Z"),
        (other, 1, "bounds", "2026-12-22T12:00:00Z"),
        (task, 4, "bounds", "2026-12-01T12:00:00Z"),
    ] {
        sqlx::query("INSERT INTO factory_verification_rejections (id, category, code, message, task_id, generation, tree, clause, created_at) VALUES ($1, 'verification', 'holdout_failed', 'check rejected candidate', $2, $3, 'tree', $4, $5)")
            .bind(uuid::Uuid::new_v4()).bind(owner).bind(generation).bind(clause).bind(at(timestamp))
            .execute(&pool).await.unwrap();
    }
    let zone = FixedOffset::east_opt(0).unwrap();
    let result = report(&pool, None, "org", "p1", Some(day("2026-12-23")),
        (at("2026-12-24T09:00:00Z"), &zone)).await.unwrap();
    assert_eq!(result.weekly_near_misses.len(), 2);
    assert_eq!(result.weekly_near_misses[0].clause, "bounds");
    assert_eq!(result.weekly_near_misses[0].count, 2);
    assert!(result.weekly_near_misses[0].implementation_fix_required);
    assert_eq!(result.weekly_near_misses[1].clause, "identity");
    assert!(!result.weekly_near_misses[1].implementation_fix_required);
}

async fn start(pool: &PgPool, project: &str, id: &str, card: &str, when: &str) {
    let when = at(when).timestamp_millis();
    assert!(
        record_run_start(pool, &run(id, project, card), when, None)
            .await
            .unwrap()
    );
}

async fn publish(pool: &PgPool, id: &str, card: &str, when: &str) {
    let publish = Publish {
        kind: "candidate_branch",
        repository: "r",
        branch: "b",
        commit: "c",
        tree: "t",
    };
    let when = at(when).timestamp_millis();
    assert!(
        record_publish(pool, &run(id, "p1", card), when, &publish)
            .await
            .unwrap()
    );
}

async fn end(
    pool: &PgPool,
    id: &str,
    when: &str,
    (outcome, class): (&str, Option<&str>),
    usage: Option<(i64, f64)>,
) {
    sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, run_id, outcome, failure_class, tokens, cost_usd) \
         VALUES ('end:' || $1, 'run_end', $2, 'org', 'p1', $1, $3, $4, $5, $6::float8::numeric)",
    )
    .bind(id)
    .bind(at(when))
    .bind(outcome)
    .bind(class)
    .bind(usage.map(|usage| usage.0))
    .bind(usage.map(|usage| usage.1))
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_card_costs_separate_daily_and_lifetime_spend(pool: PgPool) {
    schema(&pool).await;
    sqlx::query(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id,
                                     work_item_id, run_id, outcome, cost_usd)
         SELECT id, 'run_end', at::timestamptz, org, project, card, id, 'complete', usd
         FROM (VALUES
            ('a1', '2026-12-22T14:00:00Z', 'org', 'p1', 'a', 0.25),
            ('a2', '2026-12-22T15:00:00Z', 'org', 'p1', 'a', 0.50),
            ('a3', '2026-12-22T16:00:00Z', 'org', 'p1', 'a', NULL),
            ('b1', '2026-12-22T16:00:00Z', 'org', 'p1', 'b', 0),
            ('c1', '2026-12-22T16:00:00Z', 'org', 'p1', 'c', NULL),
            ('old1', '2026-12-21T16:00:00Z', 'org', 'p1', 'a', 1.25),
            ('old2', '2026-12-21T16:00:00Z', 'org', 'p1', 'a', NULL),
            ('a1', '2026-12-22T14:00:00Z', 'org', 'p1', 'a', 0.25),
            ('a4', '2026-12-23T14:00:00Z', 'org', 'p1', 'a', 5),
            ('a5', '2026-12-22T16:00:00Z', 'org', 'p2', 'a', 5),
            ('a6', '2026-12-22T16:00:00Z', 'other', 'p1', 'a', 5)
         ) AS events(id, at, org, project, card, usd) ON CONFLICT (idem_key) DO NOTHING",
    )
    .execute(&pool)
    .await
    .unwrap();
    let report = read(&pool, None, None).await.unwrap();
    let response = serde_json::to_value(report).unwrap();
    assert_eq!(
        response["cardCosts"],
        json!([
            {"workItemId": "a", "recordedUsd": 0.75, "unpricedRuns": 1, "lifetimeUsd": 2.0, "lifetimeUnpricedRuns": 2},
            {"workItemId": "b", "recordedUsd": 0.0, "unpricedRuns": 0, "lifetimeUsd": 0.0, "lifetimeUnpricedRuns": 0},
            {"workItemId": "c", "recordedUsd": null, "unpricedRuns": 1, "lifetimeUsd": null, "lifetimeUnpricedRuns": 1}
        ])
    );
    let earlier = read(&pool, None, Some("2026-12-22")).await.unwrap();
    assert_eq!(earlier.card_costs.len(), 1);
    assert_eq!(earlier.card_costs[0].lifetime_usd, Some(1.25));
    assert_eq!(earlier.card_costs[0].lifetime_unpriced_runs, 1);
}

/// Six hours behind UTC, so a day runs from 14:00 to 14:00 UTC.
async fn read(
    pool: &PgPool,
    goals: Option<&std::path::Path>,
    date: Option<&str>,
) -> Result<DailyReport, DailyError> {
    let zone = FixedOffset::west_opt(6 * 3600).unwrap();
    let now = at("2026-12-23T20:00:00Z");
    report(pool, goals, "org", "p1", date.map(day), (now, &zone)).await
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn a_day_counts_exactly_the_events_between_two_eight_o_clocks(pool: PgPool) {
    schema(&pool).await;
    // The day before: its last moment is just before 14:00 UTC.
    start(&pool, "p1", "old", "c1", "2026-12-21T15:00:00Z").await;
    end(
        &pool,
        "old",
        "2026-12-22T13:59:59.999Z",
        ("complete", None),
        Some((100, 1.0)),
    )
    .await;
    publish(&pool, "old", "c1", "2026-12-22T13:59:59.999Z").await;
    // The reported day, from its first moment to its last.
    start(&pool, "p1", "a", "c1", "2026-12-22T14:00:00Z").await;
    start(&pool, "p1", "b", "c2", "2026-12-22T15:00:00Z").await;
    start(&pool, "p1", "c", "c3", "2026-12-23T13:59:59.999Z").await;
    publish(&pool, "b", "c2", "2026-12-22T16:00:00Z").await;
    publish(&pool, "a", "c1", "2026-12-22T17:00:00Z").await;
    end(
        &pool,
        "a",
        "2026-12-22T14:00:00Z",
        ("complete", None),
        Some((250, 0.5)),
    )
    .await;
    end(
        &pool,
        "b",
        "2026-12-22T18:00:00Z",
        ("error", Some("env_failure")),
        Some((50, 0.25)),
    )
    .await;
    end(&pool, "x", "2026-12-22T18:00:00Z", ("error", None), None).await;
    end(
        &pool,
        "y",
        "2026-12-22T19:00:00Z",
        ("interrupted", None),
        None,
    )
    .await;
    // After the day, and another project.
    start(&pool, "p1", "late", "c4", "2026-12-23T14:00:00Z").await;
    start(&pool, "p2", "other", "c5", "2026-12-22T15:00:00Z").await;

    let report = read(&pool, None, None).await.unwrap();
    assert_eq!(report.date, day("2026-12-23"));
    let week = &report.weeks[0];
    assert_eq!(week.from, at("2026-12-21T14:00:00Z"));
    assert_eq!(week.to, report.to);
    assert!(week.partial);
    assert_eq!(week.failures[0].class.as_deref(), Some("env_failure"));
    assert_eq!(week.failures[0].example_run_ids, ["b"]);
    assert_eq!(
        week.failures[1],
        Failure {
            class: None,
            runs: 1,
            example_run_ids: vec!["x".to_owned()],
        }
    );
    assert_eq!(report.from, at("2026-12-22T14:00:00Z"));
    assert_eq!(report.to, at("2026-12-23T14:00:00Z"));
    let pair = |measure: scarlett_core::daily::Measure| (measure.value, measure.previous);
    // c1 published the day before, so only c2 is new.
    assert_eq!(pair(report.published), (Some(1.0), Some(1.0)));
    assert_eq!(pair(report.runs_started), (Some(3.0), Some(1.0)));
    assert_eq!(pair(report.run_success_percent), (Some(25.0), Some(100.0)));
    assert_eq!(pair(report.tokens), (Some(300.0), Some(100.0)));
    assert_eq!(pair(report.cost_usd), (Some(0.75), Some(1.0)));
    assert_eq!(
        (
            report.runs_ended,
            report.runs_with_tokens,
            report.runs_with_cost
        ),
        (4, 2, 2)
    );
    let failure = |class: Option<&str>, runs, id: &str| Failure {
        class: class.map(str::to_owned),
        runs,
        example_run_ids: vec![id.to_owned()],
    };
    assert_eq!(
        report.failures,
        [failure(None, 1, "x"), failure(Some("env_failure"), 1, "b")]
    );
    assert_eq!(report.runs_started.signal, Signal::Learning { days: 1 });

    assert_eq!(
        (report.earlier, report.later),
        (Some(day("2026-12-22")), None)
    );
    let earlier = read(&pool, None, Some("2026-12-22")).await.unwrap();
    assert_eq!(pair(earlier.runs_started), (Some(1.0), None));
    assert_eq!(
        (earlier.earlier, earlier.later),
        (None, Some(day("2026-12-23")))
    );
    assert!(matches!(
        read(&pool, None, Some("2026-12-24")).await,
        Err(DailyError::NotDue(_))
    ));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn daily_report_rolls_over_at_eight_local_time(pool: PgPool) {
    schema(&pool).await;
    start(&pool, "p1", "before", "c1", "2026-12-23T13:59:59Z").await;
    start(&pool, "p1", "after", "c2", "2026-12-23T14:00:00Z").await;
    let zone = FixedOffset::west_opt(6 * 3600).unwrap();
    let before = report(
        &pool,
        None,
        "org",
        "p1",
        None,
        (at("2026-12-23T13:59:59Z"), &zone),
    )
    .await
    .unwrap();
    let after = report(
        &pool,
        None,
        "org",
        "p1",
        None,
        (at("2026-12-23T14:00:00Z"), &zone),
    )
    .await
    .unwrap();
    assert_eq!(before.date, day("2026-12-22"));
    assert_eq!(before.from, at("2026-12-21T14:00:00Z"));
    assert_eq!(before.to, at("2026-12-22T14:00:00Z"));
    assert_eq!(before.runs_started.value, Some(0.0));
    assert_eq!(after.date, day("2026-12-23"));
    assert_eq!(after.from, at("2026-12-22T14:00:00Z"));
    assert_eq!(after.to, at("2026-12-23T14:00:00Z"));
    assert_eq!(after.runs_started.value, Some(1.0));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn goals_and_boards_show_the_end_of_the_day_not_the_present(pool: PgPool) {
    schema(&pool).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("goals.json");
    let goals = json!({"objectives": [{
        "id": "o1", "factory_project_id": "p1", "title": "Publish",
        "domain": "core",
        "since": "2026-12-21T14:00:00Z",
        "planning_inputs": {"strategy": "Improve delivery", "budget": {
            "agent_micro_usd": 100, "hosting_micro_usd": 200, "inference_micro_usd": 300
        }},
        "key_results": [{"id": "k1", "metric": "cards_published_unaided", "target_percent": 80}]
    }, {
        "id": "other", "factory_project_id": "p2", "title": "Other project",
        "domain": "core", "since": "2026-12-21T14:00:00Z",
        "planning_inputs": {"strategy": "Other", "budget": {
            "agent_micro_usd": 999, "hosting_micro_usd": 999, "inference_micro_usd": 999
        }},
        "key_results": [{"id": "other-result", "metric": "run_success", "target_percent": 80}]
    }]});
    std::fs::write(&path, goals.to_string()).unwrap();
    start(&pool, "p1", "r1", "c1", "2026-12-21T15:00:00Z").await;
    start(&pool, "p1", "r2", "c2", "2026-12-21T15:00:00Z").await;
    start(&pool, "p1", "r3", "c3", "2026-12-21T15:00:00Z").await;
    start(&pool, "p1", "r4", "c4", "2026-12-21T15:00:00Z").await;
    publish(&pool, "r1", "c1", "2026-12-22T15:00:00Z").await;
    publish(&pool, "r2", "c2", "2026-12-23T15:00:00Z").await;
    publish(&pool, "r3", "c3", "2026-12-22T16:00:00Z").await;
    sqlx::raw_sql(
        "INSERT INTO scarlett.event (idem_key, kind, at, org_id, factory_project_id, work_item_id, run_id, role, attempt, outcome)
         VALUES ('goal-end:r1', 'run_end', '2026-12-22T15:00:00Z', 'org', 'p1', 'c1', 'r1', 'work', 1, 'complete'),
                ('goal-end:r2', 'run_end', '2026-12-23T15:00:00Z', 'org', 'p1', 'c2', 'r2', 'work', 1, 'complete');",
    )
    .execute(&pool)
    .await
    .unwrap();
    let history = json!([
        {"stage": "execute", "enteredAt": "2026-12-22T15:00:00Z", "exitedAt": "2026-12-22T16:00:00Z"},
        {"stage": "pr-review", "enteredAt": "2026-12-22T16:00:00Z", "exitedAt": "2026-12-23T15:00:00Z"},
        {"stage": "done", "enteredAt": "2026-12-23T15:00:00Z"}
    ]);
    sqlx::query(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, stages, stage_history, sessions, created_by, created_at, updated_at) \
         VALUES (gen_random_uuid(), 'org', 'p1', 'w1', '[]', $1, '{}', 'local', now(), now())",
    )
    .bind(history)
    .execute(&pool)
    .await
    .unwrap();

    let report = read(&pool, Some(&path), None).await.unwrap();
    assert_eq!(serde_json::to_value(&report.planning_budgets).unwrap(), json!([{
        "objectiveId": "o1", "title": "Publish", "budget": {
            "agent_micro_usd": 100, "hosting_micro_usd": 200, "inference_micro_usd": 300
        }
    }]));
    let goal = report.goals.first().unwrap();
    assert_eq!(
        (goal.key_results[0].current_percent, goal.key_results[0].previous_percent),
        (Some(25.0), Some(0.0))
    );
    assert_eq!(report.weeks[0].waits[0].phase, "pr-review");
    assert_eq!(report.weeks[0].waits[0].wait_ms, 22 * 3_600_000);
    let board = report.boards.first().unwrap();
    assert_eq!(report.boards.len(), 1);
    assert_eq!(board.completed.value, Some(0.0));
    let load: Vec<_> = board
        .load
        .iter()
        .map(|station| (station.phase.as_str(), station.cards))
        .collect();
    assert_eq!(load, [("pr-review", 1)]);
    assert_eq!(board.biggest_wait.as_deref(), Some("pr-review"));
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn only_the_first_completed_review_after_publish_counts(pool: PgPool) {
    schema(&pool).await;
    for id in ["a", "b", "c", "d", "e"] {
        publish(&pool, id, id, "2026-12-22T14:00:00Z").await;
    }
    sqlx::raw_sql(
        "INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,outcome,cost_usd)
         SELECT 'first:' || work_item_id,'run_end','2026-12-22T16:00Z','org','p1',work_item_id,
                'review:' || work_item_id,'review','complete',CASE WHEN work_item_id != 'b' THEN 0.25 END
         FROM scarlett.event WHERE kind='publish';
         INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,card_id,work_item_id,phase,actor)
         VALUES ('in','stage_enter','2026-12-22T15:00Z','org','p1','a','underlying-item','pr-review','agent:one'),
                ('out','stage_enter','2026-12-22T16:01Z','org','p1','a','underlying-item','execute','agent:two');
         INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,outcome,cost_usd)
         VALUES ('again','run_end','2026-12-22T17:00Z','org','p1','a','again','review','complete',5),
                ('early','run_end','2026-12-22T12:00Z','org','p1','b','early','review','complete',8);"
    ).execute(&pool).await.unwrap();
    let replay = read(&pool, None, None).await.unwrap().review_replay;
    assert_eq!((replay.cards, replay.priced, replay.returned), (5, 4, 1));
    assert_eq!(replay.cost_usd, Some(1.0));
    assert!(replay.keep_review());
    sqlx::raw_sql(
        "INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role)
         VALUES ('takeover','run_start','2026-12-22T16:00Z','org','p1','a','takeover','review');
         INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id)
         VALUES ('same-publish-first','publish','2026-12-22T18:00Z','org','p1','f','same-publish-first');
         INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id,role,outcome,cost_usd)
         VALUES ('same-review-after','run_end','2026-12-22T18:00Z','org','p1','f','same-review-after','review','complete',0.5),
                ('same-review-before','run_end','2026-12-22T19:00Z','org','p1','g','same-review-before','review','complete',9);
         INSERT INTO scarlett.event (idem_key,kind,at,org_id,factory_project_id,work_item_id,run_id)
         VALUES ('same-publish-after','publish','2026-12-22T19:00Z','org','p1','g','same-publish-after');"
    ).execute(&pool).await.unwrap();
    let replay = read(&pool, None, None).await.unwrap().review_replay;
    assert_eq!((replay.cards, replay.priced, replay.returned), (6, 5, 0));
    assert_eq!(replay.cost_usd, Some(1.5));
    assert!(!replay.keep_review());
    assert!(
        !read(&pool, None, Some("2026-12-22"))
            .await
            .unwrap()
            .review_replay
            .keep_review()
    );
}

#[sqlx::test(migrations = false)]
#[ignore = "needs DATABASE_URL"]
async fn a_project_without_events_has_a_report_and_no_neighbours(pool: PgPool) {
    schema(&pool).await;
    let report = read(&pool, None, None).await.unwrap();
    assert_eq!(report.runs_started.value, Some(0.0));
    assert_eq!(report.run_success_percent.value, None);
    assert_eq!((report.earlier, report.later), (None, None));
    assert!(report.boards.is_empty() && report.goals.is_empty());
}
