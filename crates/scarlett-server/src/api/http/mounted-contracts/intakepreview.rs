use super::*;

const PROJECT: &str = "c0010000-0000-4000-8000-000000000001";
const TEST_DECISION: &str = "c0100000-0000-4000-8000-000000000001";
const ROUTE_AGAIN_DECISION: &str = "c0100000-0000-4000-8000-000000000002";

async fn insert_decision(
    pool: &sqlx::PgPool,
    id: &str,
    key: &str,
    outcome: &str,
    route_id: Option<&str>,
    title: &str,
    arrival: Option<Value>,
    age_minutes: i32,
) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_intake_decisions
            (id, org_id, factory_project_id, idempotency_key, outcome, evaluator,
             board_key, route_id, reason, source_key, title, url, arrival, decided_at)
         VALUES ($1::uuid, 'local', $2, $3, $4, 'intake-order', NULL, $5, NULL,
                 $6, $7, NULL, $8::jsonb,
                 date_trunc('milliseconds', statement_timestamp()) - $9 * interval '1 minute')",
    )
    .bind(id)
    .bind(PROJECT)
    .bind(key)
    .bind(outcome)
    .bind(route_id)
    .bind(
        arrival
            .as_ref()
            .and_then(|value| value["sourceKey"].as_str()),
    )
    .bind(title)
    .bind(arrival.as_ref())
    .bind(age_minutes)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn intake_dry_run_test_history_skipped_and_route_again_use_local_state_only() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(crate::units::RouteAgainWake::default()));
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at)
         VALUES ($1::uuid, 'local', 'local', 'Mounted intake evidence', now(), now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;

    let test_arrival = json!({
        "type":"upsertLinkedWorkItem",
        "idempotencyKey":"mounted-intake-test",
        "board":"work",
        "source":"github-issue",
        "sourceKey":"mounted:test:issue:1",
        "title":"Mounted intake test issue",
        "url":null,
        "stage":"intake",
        "metadata":{"labels":["fixture"],"author":"local-fixture"}
    });
    let reroute_arrival = json!({
        "type":"upsertLinkedWorkItem",
        "idempotencyKey":"mounted-route-again",
        "board":"work",
        "source":"github-issue",
        "sourceKey":"mounted:route-again:issue:2",
        "title":"Mounted route again issue",
        "url":null,
        "stage":"intake",
        "metadata":{"labels":[],"author":"local-fixture"}
    });
    sqlx::query(
        "INSERT INTO factory_intake_route_locks
            (id, org_id, factory_project_id, locked_at, seeded_defaults, intake_order, intake_order_origin, intake_evaluator)
         VALUES (gen_random_uuid(), 'local', $1, now(),
                 '[\"outside-authors\",\"outside-author-pull-requests\",\"pull-requests\",\"closed-completed\",\"closed-canceled\",\"reopened\",\"pull-request-merged\",\"pull-request-closed\",\"pull-request-closed-issue\",\"pull-request-updated\",\"pull-request-review-requested\",\"linked-pull-request\",\"everything-else\"]'::jsonb,
                 '[\"work\"]'::jsonb, 'explicit', 'intake-order')",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_intake_routes
            (id, org_id, factory_project_id, name, enabled, position, when_condition,
             board_key, phase_key, on_events, join_closed_issue, opened_files_pull_requests,
             outsider_pull_requests_gated, revision, created_by, created_at, updated_by, updated_at)
         VALUES ('c0200000-0000-4000-8000-000000000001', 'local', $1,
                 'Local intake issue fallback', true, 0, NULL, 'work', 'intake',
                 '[\"work_item.opened\"]'::jsonb, false, true, false, 1,
                 'local', now(), 'local', now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    insert_decision(
        &fx.pool,
        TEST_DECISION,
        "mounted:intake:test",
        "not_routed",
        None,
        "Mounted intake test issue",
        Some(test_arrival.clone()),
        4,
    )
    .await?;
    insert_decision(
        &fx.pool,
        ROUTE_AGAIN_DECISION,
        "mounted:intake:route-again",
        "not_routed",
        None,
        "Mounted route again issue",
        Some(reroute_arrival),
        3,
    )
    .await?;
    insert_decision(
        &fx.pool,
        "c0100000-0000-4000-8000-000000000003",
        "mounted:intake:skip:first",
        "rule_skipped",
        Some("mounted-rule"),
        "Older skipped intake",
        None,
        5,
    )
    .await?;
    insert_decision(
        &fx.pool,
        "c0100000-0000-4000-8000-000000000004",
        "mounted:intake:skip:latest",
        "rule_skipped",
        Some("mounted-rule"),
        "Latest skipped intake",
        None,
        2,
    )
    .await?;
    insert_decision(
        &fx.pool,
        "c0100000-0000-4000-8000-000000000005",
        "mounted:intake:skip:retired",
        "rule_retired",
        Some("mounted-rule"),
        "Retired is not skipped",
        None,
        1,
    )
    .await?;
    insert_decision(
        &fx.pool,
        "c0100000-0000-4000-8000-000000000006",
        "mounted:intake:skip:foreign",
        "rule_skipped",
        Some("mounted-rule"),
        "Foreign organization skip",
        None,
        1,
    )
    .await?;
    sqlx::query(
        "UPDATE factory_intake_decisions SET org_id = 'other-org'
         WHERE id = 'c0100000-0000-4000-8000-000000000006'::uuid",
    )
    .execute(&fx.pool)
    .await?;
    let initial_decisions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_decisions WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let initial_cards: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_board_items WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;

    let draft = json!({
        "boards":[{
            "boardKey":"work",
            "routes":[{
                "name":"Draft intake match",
                "when":{"operator":"AND","conditions":[
                    {"field":"item.title","operator":"equals","value":"Mounted intake test issue"}
                ]},
                "target":{"phaseKey":"intake"},
                "on":["work_item.opened"]
            }]
        }]
    });
    let (dry_status, dry) = send(
        &router,
        Method::POST,
        &format!("/web/factory/projects/{PROJECT}/intake/dry-run"),
        Some(draft),
    )
    .await?;
    assert_eq!(dry_status, StatusCode::OK, "{dry}");
    assert_eq!(dry["sampled"], 2);
    assert_eq!(dry["items"].as_array().map(Vec::len), Some(2));
    let dry_item = dry["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == TEST_DECISION))
        .expect("dry run includes the stored not-routed issue");
    assert_eq!(dry_item["kind"], "not_routed");
    assert_eq!(dry_item["title"], "Mounted intake test issue");
    assert_eq!(dry_item["placement"]["boardKey"], "work");
    assert_eq!(dry_item["placement"]["phase"], "intake");
    assert_eq!(dry_item["placement"]["routeId"], "draft:work:0");
    assert_eq!(dry_item["before"]["boardKey"], "work");
    assert_eq!(dry_item["matched"][0]["routeId"], "draft:work:0");
    let after_dry_routes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_routes WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after_dry_routes, 1);
    let after_dry_decisions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_decisions WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let after_dry_cards: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_board_items WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after_dry_decisions, initial_decisions);
    assert_eq!(after_dry_cards, initial_cards);
    let rules_before_test: Value = sqlx::query_scalar(
        "SELECT coalesce(jsonb_agg(jsonb_build_object(
            'id', id::text, 'name', name, 'enabled', enabled, 'position', position,
            'when', when_condition, 'board', board_key, 'phase', phase_key, 'events', on_events
         ) ORDER BY position), '[]'::jsonb)
         FROM factory_intake_routes WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let test_decision_before: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('outcome', outcome, 'arrival', arrival,
                                  'resolvedAt', resolved_at, 'resolvedBy', resolved_by)
         FROM factory_intake_decisions WHERE org_id = 'local'
           AND factory_project_id = $1 AND id = $2::uuid",
    )
    .bind(PROJECT)
    .bind(TEST_DECISION)
    .fetch_one(&fx.pool)
    .await?;

    let (test_status, test) = send(
        &router,
        Method::POST,
        &format!("/web/factory/projects/{PROJECT}/intake/test"),
        Some(json!({"itemId":TEST_DECISION})),
    )
    .await?;
    assert_eq!(test_status, StatusCode::OK, "{test}");
    assert_eq!(test["item"]["kind"], "not_routed");
    assert_eq!(test["item"]["id"], TEST_DECISION);
    assert_eq!(test["item"]["title"], "Mounted intake test issue");
    assert_eq!(test["placement"]["boardKey"], "work");
    assert_eq!(test["placement"]["phase"], "intake");
    let test_routes_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_routes WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(test_routes_after, 1);
    let saved_route: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('id', id::text, 'name', name, 'enabled', enabled,
                                  'position', position, 'board', board_key, 'phase', phase_key,
                                  'events', on_events, 'when', when_condition)
         FROM factory_intake_routes WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        saved_route,
        json!({
            "id":"c0200000-0000-4000-8000-000000000001",
            "name":"Local intake issue fallback",
            "enabled":true,
            "position":0,
            "board":"work",
            "phase":"intake",
            "events":["work_item.opened"],
            "when":null
        })
    );

    let after_test_decisions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_decisions WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let after_test_cards: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_board_items WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after_test_decisions, initial_decisions);
    assert_eq!(after_test_cards, initial_cards);
    let rules_after_test: Value = sqlx::query_scalar(
        "SELECT coalesce(jsonb_agg(jsonb_build_object(
            'id', id::text, 'name', name, 'enabled', enabled, 'position', position,
            'when', when_condition, 'board', board_key, 'phase', phase_key, 'events', on_events
         ) ORDER BY position), '[]'::jsonb)
         FROM factory_intake_routes WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(rules_after_test, rules_before_test);
    let test_decision_after: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('outcome', outcome, 'arrival', arrival,
                                  'resolvedAt', resolved_at, 'resolvedBy', resolved_by)
         FROM factory_intake_decisions WHERE org_id = 'local'
           AND factory_project_id = $1 AND id = $2::uuid",
    )
    .bind(PROJECT)
    .bind(TEST_DECISION)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(test_decision_after, test_decision_before);

    sqlx::query(
        "UPDATE factory_intake_decisions
         SET decided_at = CASE id
             WHEN $2::uuid THEN '2026-01-02T00:00:00.012900Z'::timestamptz
             ELSE '2026-01-02T00:00:00.012100Z'::timestamptz
         END
         WHERE org_id = 'local' AND factory_project_id = $1
           AND id IN ($2::uuid, $3::uuid)",
    )
    .bind(PROJECT)
    .bind(TEST_DECISION)
    .bind(ROUTE_AGAIN_DECISION)
    .execute(&fx.pool)
    .await?;

    let history_path = format!("/web/factory/projects/{PROJECT}/intake/not-routed?limit=10");
    let (history_status, history) = send(&router, Method::GET, &history_path, None).await?;
    assert_eq!(history_status, StatusCode::OK, "{history}");
    let not_routed = history["notRouted"].as_array().expect("notRouted array");
    assert_eq!(not_routed.len(), 2);
    assert!(not_routed.iter().any(|row| {
        row["id"] == TEST_DECISION
            && row["title"] == "Mounted intake test issue"
            && row["outcome"] == "not_routed"
    }));
    assert!(
        not_routed
            .iter()
            .any(|row| row["id"] == ROUTE_AGAIN_DECISION)
    );
    assert_eq!(not_routed[0]["id"], TEST_DECISION);
    assert_eq!(not_routed[1]["id"], ROUTE_AGAIN_DECISION);
    assert!(not_routed.iter().all(|row| row.get("arrival").is_none()));
    assert_eq!(history["nextCursor"], Value::Null);
    assert_eq!(history["canEdit"], true);

    let (invalid_cursor_status, invalid_cursor) = send(
        &router,
        Method::GET,
        "/web/factory/projects/c0010000-0000-4000-8000-000000000099/intake/not-routed?cursor=2026-01-02T00%3A00%3A00.012Z_not-a-uuid",
        None,
    )
    .await?;
    assert_eq!(
        invalid_cursor_status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{invalid_cursor}"
    );
    assert_eq!(invalid_cursor["error"], "invalid_intake_cursor");

    let (first_page_status, first_page) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/intake/not-routed?limit=1"),
        None,
    )
    .await?;
    assert_eq!(first_page_status, StatusCode::OK, "{first_page}");
    assert_eq!(first_page["notRouted"].as_array().map(Vec::len), Some(1));
    assert_eq!(first_page["notRouted"][0]["id"], TEST_DECISION);
    let next_cursor = first_page["nextCursor"].as_str().expect("next page cursor");
    let (second_page_status, second_page) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/intake/not-routed?limit=1&cursor={next_cursor}"),
        None,
    )
    .await?;
    assert_eq!(second_page_status, StatusCode::OK, "{second_page}");
    assert_eq!(second_page["notRouted"].as_array().map(Vec::len), Some(1));
    assert_eq!(second_page["notRouted"][0]["id"], ROUTE_AGAIN_DECISION);
    assert_eq!(second_page["nextCursor"], Value::Null);

    let (maximum_page_status, maximum_page) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/intake/not-routed?limit=100"),
        None,
    )
    .await?;
    assert_eq!(maximum_page_status, StatusCode::OK, "{maximum_page}");
    assert_eq!(maximum_page["notRouted"].as_array().map(Vec::len), Some(2));
    assert_eq!(maximum_page["nextCursor"], Value::Null);

    let (skipped_status, skipped) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/intake/skipped?limit=invalid"),
        None,
    )
    .await?;
    assert_eq!(skipped_status, StatusCode::OK, "{skipped}");
    let groups = skipped["skipped"].as_array().expect("skipped array");
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["routeId"], "mounted-rule");
    assert_eq!(groups[0]["count"], 2);
    assert_eq!(groups[0]["latest"]["title"], "Latest skipped intake");

    let route_again_path = format!(
        "/web/factory/projects/{PROJECT}/intake/not-routed/{ROUTE_AGAIN_DECISION}/route-again"
    );
    let rejected_path = format!(
        "/web/factory/projects/{PROJECT}/intake/not-routed/c0100000-0000-4000-8000-000000000099/route-again"
    );
    let (rejected_status, rejected) = send(&router, Method::POST, &rejected_path, None).await?;
    assert_eq!(rejected_status, StatusCode::NOT_FOUND, "{rejected}");
    assert_eq!(rejected["error"], "intake_decision_not_found");
    let rejected_writes: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_deferred_decisions
         WHERE org_id = 'local' AND factory_project_id = $1
           AND decision->>'sourceKey' = 'mounted:route-again:issue:2'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(rejected_writes, 0);
    let (first_attempt, second_attempt) = tokio::join!(
        send(&router, Method::POST, &route_again_path, None),
        send(&router, Method::POST, &route_again_path, None),
    );
    let (first_status, first_body) = first_attempt?;
    let (second_status, second_body) = second_attempt?;
    assert_eq!(first_status, StatusCode::ACCEPTED, "{first_body}");
    assert_eq!(second_status, StatusCode::ACCEPTED, "{second_body}");
    assert_eq!(first_body, second_body);
    let again = first_body;
    assert_eq!(again["status"], "queued");
    assert_eq!(again["boardKey"], "work");
    assert_eq!(again["phaseKey"], "intake");
    assert!(
        again["routeId"]
            .as_str()
            .is_some_and(|route| !route.is_empty())
    );
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_deferred_decisions
         WHERE org_id = 'local' AND factory_project_id = $1
           AND decision->>'sourceKey' = 'mounted:route-again:issue:2'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(queued, 1);
    let enqueue_decision: (String, String, String) = sqlx::query_as(
        "SELECT idempotency_key, decision->>'idempotencyKey', status
         FROM factory_deferred_decisions WHERE org_id = 'local'
           AND factory_project_id = $1 AND decision->>'sourceKey' = 'mounted:route-again:issue:2'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(enqueue_decision.0, enqueue_decision.1);
    assert_eq!(enqueue_decision.2, "pending");

    let (pending_again_status, pending_again) = send(
        &router,
        Method::POST,
        &format!(
            "/web/factory/projects/{PROJECT}/intake/not-routed/{ROUTE_AGAIN_DECISION}/route-again"
        ),
        None,
    )
    .await?;
    assert_eq!(
        pending_again_status,
        StatusCode::ACCEPTED,
        "{pending_again}"
    );
    assert_eq!(pending_again, again);
    let reconstructed_router = router_for(&fx)
        .await?
        .layer(axum::Extension(crate::units::RouteAgainWake::default()));
    let (reconstructed_pending_status, reconstructed_pending) =
        send(&reconstructed_router, Method::POST, &route_again_path, None).await?;
    assert_eq!(
        reconstructed_pending_status,
        StatusCode::ACCEPTED,
        "{reconstructed_pending}"
    );
    assert_eq!(reconstructed_pending, again);
    let concurrent_attempts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_deferred_decisions
         WHERE org_id = 'local' AND factory_project_id = $1
           AND decision->>'sourceKey' = 'mounted:route-again:issue:2'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(concurrent_attempts, 1);
    let (ingress_count, evaluation_count, routed_again_audits): (i64, i64, i64) = sqlx::query_as(
        "SELECT
            (SELECT count(*) FROM factory_rule_ingress WHERE org_id = 'local'
              AND factory_project_id = $1 AND identity LIKE 'intake-route-again:%'),
            (SELECT count(*) FROM factory_rule_evaluations e
              JOIN factory_rule_ingress i ON i.id::text = e.ingress_id
              WHERE i.org_id = 'local' AND i.factory_project_id = $1
                AND i.identity LIKE 'intake-route-again:%'),
            (SELECT count(*) FROM audit_events WHERE org_id = 'local'
              AND factory_project_id = $1 AND action = 'factory.intake.routed_again'
              AND targets @> $2::jsonb)",
    )
    .bind(PROJECT)
    .bind(json!([{"type":"intake_decision","id":ROUTE_AGAIN_DECISION,"name":"Mounted route again issue"}]))
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(ingress_count, 1);
    assert_eq!(evaluation_count, 1);
    assert_eq!(routed_again_audits, 1);
    let queued_source: String = sqlx::query_scalar(
        "SELECT source_key FROM factory_deferred_decisions WHERE org_id = 'local'
           AND factory_project_id = $1 AND decision->>'sourceKey' = 'mounted:route-again:issue:2'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let pre_worker_decision_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_decisions WHERE org_id = 'local'
           AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(queued_source, "mounted:route-again:issue:2");
    assert_eq!(pre_worker_decision_count, initial_decisions);

    let after_decisions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_decisions WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    let after_cards: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_board_items WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after_decisions, initial_decisions);
    assert_eq!(after_cards, initial_cards);
    let current: (String, Option<chrono::DateTime<chrono::Utc>>, Value) = sqlx::query_as(
        "SELECT outcome, resolved_at, arrival FROM factory_intake_decisions
         WHERE org_id = 'local' AND factory_project_id = $1 AND id = $2::uuid",
    )
    .bind(PROJECT)
    .bind(ROUTE_AGAIN_DECISION)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(current.0, "not_routed");
    assert_eq!(current.1, None);
    assert_eq!(
        current.2,
        json!({
            "type":"upsertLinkedWorkItem",
            "idempotencyKey":"mounted-route-again",
            "board":"work",
            "source":"github-issue",
            "sourceKey":"mounted:route-again:issue:2",
            "title":"Mounted route again issue",
            "url":null,
            "stage":"intake",
            "metadata":{"labels":[],"author":"local-fixture"}
        })
    );

    let mut restarted_scan = crate::units::intake_route_again_worker::RouteScan::default();
    let feed = crate::units::Feed::default();
    let recovered =
        crate::units::intake_route_again_worker::step(&fx.pool, &feed, &mut restarted_scan)
            .await?;
    assert_eq!(recovered, 1);
    let resolved: (String, bool) = sqlx::query_as(
        "SELECT outcome, resolved_at IS NOT NULL FROM factory_intake_decisions
         WHERE org_id = 'local' AND factory_project_id = $1 AND id = $2::uuid",
    )
    .bind(PROJECT)
    .bind(ROUTE_AGAIN_DECISION)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(resolved, ("not_routed".to_owned(), true));
    let settled_decisions: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_intake_decisions WHERE org_id = 'local'
           AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(settled_decisions, initial_decisions + 1);

    let stable_attempt: (String, String, String, Value) = sqlx::query_as(
        "SELECT idempotency_key, status, decision->>'idempotencyKey', decision
         FROM factory_deferred_decisions
         WHERE org_id = 'local' AND factory_project_id = $1
           AND decision->>'sourceKey' = 'mounted:route-again:issue:2'",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stable_attempt.1, "succeeded");
    assert_eq!(stable_attempt.0, stable_attempt.2);
    assert_eq!(stable_attempt.3["sourceKey"], "mounted:route-again:issue:2");

    let (post_restart_status, post_restart) =
        send(&router, Method::POST, &route_again_path, None).await?;
    assert_eq!(post_restart_status, StatusCode::CONFLICT, "{post_restart}");
    assert_eq!(post_restart["error"], "intake_decision_resolved");
    let (repeated_restart_status, repeated_restart) =
        send(&reconstructed_router, Method::POST, &route_again_path, None).await?;
    assert_eq!(
        repeated_restart_status,
        StatusCode::CONFLICT,
        "{repeated_restart}"
    );
    assert_eq!(repeated_restart["error"], "intake_decision_resolved");
    let (resolved_original, placed_history): (i64, i64) = sqlx::query_as(
        "SELECT
           (SELECT count(*) FROM factory_intake_decisions WHERE org_id = 'local'
              AND factory_project_id = $1 AND id = $2::uuid
              AND outcome = 'not_routed' AND resolved_at IS NOT NULL),
           (SELECT count(*) FROM factory_intake_decisions WHERE org_id = 'local'
              AND factory_project_id = $1 AND source_key = 'mounted:route-again:issue:2'
              AND outcome = 'placed')",
    )
    .bind(PROJECT)
    .bind(ROUTE_AGAIN_DECISION)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(resolved_original, 1);
    assert_eq!(placed_history, 1);

    let sources: Vec<(String, String)> = sqlx::query_as(
        "SELECT source_key, work_item_id::text FROM factory_work_item_sources
         WHERE org_id = 'local' AND factory_project_id = $1
           AND source_key = 'github:issue:mounted:route-again:issue:2'",
    )
    .bind(PROJECT)
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(sources.len(), 1);
    let (source_key, work_item_id) = &sources[0];
    assert_eq!(source_key, "github:issue:mounted:route-again:issue:2");
    let cards: Vec<(String, String, String, Value, Value)> = sqlx::query_as(
        "SELECT id::text, work_item_id, board, stages, metadata FROM factory_board_items
         WHERE org_id = 'local' AND factory_project_id = $1 AND work_item_id = $2",
    )
    .bind(PROJECT)
    .bind(work_item_id)
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(cards.len(), 1);
    let (card_id, card_work_item, board, stages, tags) = &cards[0];
    assert_eq!(card_work_item, work_item_id);
    assert_eq!(board, "work");
    assert_eq!(stages, &json!(["intake"]));
    assert_eq!(tags["flowItem"], "triage");
    assert_eq!(tags["planType"], "unplanned");

    let replayed = crate::units::intake_route_again_worker::step(
        &fx.pool,
        &feed,
        &mut crate::units::intake_route_again_worker::RouteScan::default(),
    )
    .await?;
    assert_eq!(replayed, 0);
    let source_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_work_item_sources WHERE org_id = 'local'
           AND factory_project_id = $1 AND source_key = $2",
    )
    .bind(PROJECT)
    .bind(source_key)
    .fetch_one(&fx.pool)
    .await?;
    let card_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_board_items WHERE org_id = 'local'
           AND factory_project_id = $1 AND work_item_id = $2",
    )
    .bind(PROJECT)
    .bind(work_item_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(source_count, 1);
    assert_eq!(card_count, 1);
    let stable_card: (String, String, String, Value, Value) = sqlx::query_as(
        "SELECT id::text, work_item_id, board, stages, metadata FROM factory_board_items
         WHERE org_id = 'local' AND factory_project_id = $1 AND id = $2::uuid",
    )
    .bind(PROJECT)
    .bind(card_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stable_card, cards[0]);
    Ok(())
}
