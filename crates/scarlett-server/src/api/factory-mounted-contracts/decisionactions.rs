use super::*;

const PROJECT: &str = "a9100000-0000-4000-8000-000000000001";
const PEER_PROJECT: &str = "a9100000-0000-4000-8000-000000000002";
const APPROVE_ID: &str = "a9200000-0000-4000-8000-000000000001";
const DISMISS_ID: &str = "a9200000-0000-4000-8000-000000000002";
const RETRY_ID: &str = "a9200000-0000-4000-8000-000000000003";
const FAILED_ID: &str = "a9200000-0000-4000-8000-000000000004";

async fn mutation_snapshot(pool: &sqlx::PgPool) -> TestResult<Value> {
    Ok(sqlx::query_scalar(
        "SELECT jsonb_build_object(\
            'decisions', (SELECT COALESCE(jsonb_agg(to_jsonb(d) ORDER BY d.id), '[]'::jsonb) \
                FROM factory_deferred_decisions d WHERE d.factory_project_id = $1), \
            'receipts', (SELECT COALESCE(jsonb_agg(to_jsonb(r) ORDER BY r.id), '[]'::jsonb) \
                FROM factory_attention_receipts r WHERE r.factory_project_id = $1), \
            'audits', (SELECT COALESCE(jsonb_agg(to_jsonb(a) ORDER BY a.id), '[]'::jsonb) \
                FROM audit_events a WHERE a.factory_project_id = $1))",
    )
    .bind(PROJECT)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn failed_attention_pagination_follows_completion_order_without_gaps_or_duplicates() -> TestResult {
    let fx = fixture().await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Attention sort', now(), now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    crate::units::factory_intake_registry::seed_new_project(&fx.pool, "local", PROJECT).await?;
    sqlx::query(
        "INSERT INTO factory_deferred_decisions \
         (id, org_id, factory_project_id, evaluation_id, idempotency_key, causal_chain, \
          decision, status, attempts, failure_occurrence, failure_code, last_error, \
          available_at, created_at, updated_at, completed_at) VALUES \
          ($1::uuid, 'local', $4, 'attention-sort-1', 'attention-sort-1', '[]', \
           '{\"type\":\"sendMessage\"}', 'failed', 1, 1, 'run_failed', 'target first', now(), \
           '2026-01-01T00:00:00Z', '2026-01-03T00:00:00Z', '2026-01-01T00:00:00.000900Z'), \
          ($2::uuid, 'local', $4, 'attention-sort-2', 'attention-sort-2', '[]', \
           '{\"type\":\"sendMessage\"}', 'failed', 1, 1, 'run_failed', 'target second', now(), \
           '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z', '2026-01-01T00:00:00.000100Z'), \
          ($3::uuid, 'local', $4, 'attention-sort-3', 'attention-sort-3', '[]', \
           '{\"type\":\"sendMessage\"}', 'failed', 1, 1, 'run_failed', 'target third', now(), \
           '2026-01-03T00:00:00Z', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00.000500Z')",
    )
    .bind(APPROVE_ID)
    .bind(DISMISS_ID)
    .bind(RETRY_ID)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_deferred_decisions \
         (id, org_id, factory_project_id, evaluation_id, idempotency_key, causal_chain, \
          decision, status, attempts, failure_occurrence, failure_code, last_error, \
          available_at, created_at, updated_at, completed_at) \
         SELECT ('a9220000-0000-4000-8000-' || lpad(to_hex(n), 12, '0'))::uuid, \
                'local', $1::uuid, 'attention-distractor-' || n, 'attention-distractor-' || n, '[]', \
                '{\"type\":\"sendMessage\"}'::jsonb, 'failed', 1, 1, 'run_failed', 'unmatched', now(), \
                '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z', '2026-02-01T00:00:00Z' \
         FROM generate_series(1, 51) AS n",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;

    let router = router_for(&fx).await?;
    let expected = [RETRY_ID, DISMISS_ID, APPROVE_ID];
    let mut actual = Vec::with_capacity(expected.len());
    let mut before = None;
    for _ in 0..expected.len() {
        let path = before.as_ref().map_or_else(
            || format!("/web/factory/projects/{PROJECT}/attention?kind=automation-failed&search=target&limit=1"),
            |cursor: &String| format!("/web/factory/projects/{PROJECT}/attention?kind=automation-failed&search=target&limit=1&before={cursor}"),
        );
        let (status, body) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let items = body["items"].as_array().ok_or("attention items missing")?;
        assert_eq!(items.len(), 1, "{body}");
        actual.push(
            items[0]["decisionId"]
                .as_str()
                .ok_or("decision id missing")?
                .to_owned(),
        );
        before = body["nextCursor"].as_str().map(str::to_owned);
        if actual.len() < expected.len() {
            assert!(before.is_some(), "pagination stopped before all failures: {body}");
        } else {
            assert!(before.is_none(), "pagination continued after all failures: {body}");
        }
    }
    assert_eq!(actual, expected);
    Ok(())
}

#[tokio::test]
async fn project_decisions_and_attention_routes_preserve_action_state() -> TestResult {
    let fx = fixture().await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Decision actions', now(), now())",
    )
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'local', 'Decision actions peer', now(), now())",
    )
    .bind(PEER_PROJECT)
    .execute(&fx.pool)
    .await?;
    crate::units::factory_intake_registry::seed_new_project(&fx.pool, "local", PROJECT).await?;
    crate::units::factory_intake_registry::seed_new_project(&fx.pool, "local", PEER_PROJECT)
        .await?;
    sqlx::query(
        "INSERT INTO factory_deferred_decisions \
         (id, org_id, factory_project_id, evaluation_id, idempotency_key, causal_chain, \
          decision, status, attempts, failure_occurrence, failure_code, last_error, \
          available_at, created_at, updated_at) VALUES \
          ($1::uuid, 'local', $5, 'eval-approve', 'decision-actions-approve', '[]', \
          '{\"type\":\"sendMessage\",\"role\":\"work\"}', 'proposed', 3, 0, NULL, NULL, now(), \
          '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z'), \
          ($2::uuid, 'local', $5, 'eval-dismiss', 'decision-actions-dismiss', '[]', \
          '{\"type\":\"transition\",\"board\":\"work\",\"stage\":\"execute\"}', 'proposed', 1, 0, NULL, NULL, now(), \
          '2026-01-02T00:00:00Z', '2026-01-02T00:00:00Z'), \
          ($3::uuid, 'local', $5, 'eval-retry', 'decision-actions-retry', '[]', \
          '{\"type\":\"sendMessage\"}', 'failed', 4, 2, 'run_failed', 'retry this failure', now(), \
          '2026-01-03T00:00:00Z', '2026-01-03T00:00:00Z'), \
          ($4::uuid, 'local', $5, 'eval-failed', 'decision-actions-failed', '[]', \
          '{\"type\":\"invokeSkill\",\"role\":\"work\",\"skillName\":\"factory-plan\"}', \
          'failed', 2, 1, 'run_failed', 'visible failure detail', now(), \
          '2026-01-04T00:00:00Z', '2026-01-04T00:00:00Z')",
    )
    .bind(APPROVE_ID)
    .bind(DISMISS_ID)
    .bind(RETRY_ID)
    .bind(FAILED_ID)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_attention_receipts \
         (id, org_id, factory_project_id, user_id, kind, source_id, occurrence, state, \
          read_at, archived_at, created_at, updated_at) VALUES \
         ('c9200000-0000-4000-8000-000000000001'::uuid, 'local', $1::uuid, 'local', \
          'automation-proposed', $2, 0, 'read', now(), NULL, now(), now()), \
         ('c9200000-0000-4000-8000-000000000002'::uuid, 'local', $1::uuid, 'local', \
          'automation-failed', $3, 2, 'read', now(), NULL, now(), now())",
    )
    .bind(PROJECT)
    .bind(APPROVE_ID)
    .bind(RETRY_ID)
    .execute(&fx.pool)
    .await?;

    let router = router_for(&fx).await?;
    let before_wrong_methods = mutation_snapshot(&fx.pool).await?;
    for (decision, action) in [
        (APPROVE_ID, "approve"),
        (DISMISS_ID, "dismiss"),
        (RETRY_ID, "retry"),
    ] {
        let path = format!("/web/factory/projects/{PROJECT}/decisions/{decision}/{action}");
        for method in [
            Method::GET,
            Method::HEAD,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
        ] {
            let (status, _, _) = raw(&router, method.clone(), &path, None).await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {path}");
        }
    }
    assert_eq!(mutation_snapshot(&fx.pool).await?, before_wrong_methods);
    let (status, attention) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/attention?limit=10"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{attention}");
    assert_eq!(attention["kinds"]["automation-failed"]["open"], 2);
    assert_eq!(attention["kinds"]["automation-failed"]["unread"], 1);
    assert_eq!(attention["kinds"]["automation-proposed"]["open"], 2);
    assert_eq!(attention["kinds"]["automation-proposed"]["unread"], 1);
    let items = attention["items"]
        .as_array()
        .ok_or("attention items missing")?;
    assert_eq!(items.len(), 4);
    assert!(items.iter().any(|item| {
        item["decisionId"] == FAILED_ID
            && item["kind"] == "automation-failed"
            && item["detail"] == "visible failure detail"
            && item["failureCode"] == "run_failed"
            && item["canRetry"] == true
    }));
    assert!(items.iter().any(|item| {
        item["decisionId"] == APPROVE_ID
            && item["kind"] == "automation-proposed"
            && item["detail"] == "Waiting for approval to run work"
            && item["decisionType"] == "sendMessage"
    }));

    let (status, peer_decisions) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PEER_PROJECT}/decisions?statuses=proposed,failed"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{peer_decisions}");
    assert!(
        peer_decisions["decisions"]
            .as_array()
            .is_some_and(|rows| rows.is_empty())
    );
    let (status, peer_attention) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PEER_PROJECT}/attention?limit=10"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{peer_attention}");
    assert!(
        peer_attention["items"]
            .as_array()
            .is_some_and(|items| items.is_empty())
    );
    let (status, cross_project_approval) = send(
        &router,
        Method::POST,
        &format!("/web/factory/projects/{PEER_PROJECT}/decisions/{APPROVE_ID}/approve"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{cross_project_approval}");
    assert_eq!(cross_project_approval["error"], "decision_not_proposed");
    let (status, cross_project_retry) = send(
        &router,
        Method::POST,
        &format!("/web/factory/projects/{PEER_PROJECT}/decisions/{RETRY_ID}/retry"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{cross_project_retry}");
    assert_eq!(cross_project_retry["error"], "decision_not_retryable");

    let actions = [
        (APPROVE_ID, "approve", "pending"),
        (DISMISS_ID, "dismiss", "dismissed"),
        (RETRY_ID, "retry", "retry"),
    ];
    for (id, action, expected_status) in actions {
        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/web/factory/projects/{PROJECT}/decisions/{id}/{action}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{action}: {body}");
        assert_eq!(body["decision"]["id"], id);
        assert_eq!(body["decision"]["status"], expected_status);
    }

    let (status, decisions) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/decisions?statuses=pending,dismissed,retry"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{decisions}");
    let rows = decisions["decisions"]
        .as_array()
        .ok_or("decision list missing")?;
    for (id, expected_status) in [
        (APPROVE_ID, "pending"),
        (DISMISS_ID, "dismissed"),
        (RETRY_ID, "retry"),
    ] {
        assert!(
            rows.iter()
                .any(|row| { row["id"] == id && row["status"] == expected_status }),
            "decision {id} did not persist as {expected_status}: {rows:?}"
        );
    }
    assert!(!rows.iter().any(|row| row["id"] == FAILED_ID));

    let (status, remaining_attention) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/attention?limit=10"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{remaining_attention}");
    assert_eq!(remaining_attention["kinds"]["automation-failed"]["open"], 1);
    assert_eq!(
        remaining_attention["kinds"]["automation-failed"]["unread"],
        1
    );
    assert_eq!(
        remaining_attention["kinds"]["automation-proposed"]["open"],
        0
    );
    let remaining = remaining_attention["items"]
        .as_array()
        .ok_or("remaining attention items missing")?;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["decisionId"], FAILED_ID);

    let stored: Vec<(
        String,
        String,
        i32,
        i32,
        Option<String>,
        Option<String>,
        Option<String>,
        bool,
        bool,
    )> = sqlx::query_as(
        "SELECT id::text, status, attempts, delivery_generation, failure_code, last_error, approved_by, \
                approved_at IS NOT NULL, completed_at IS NOT NULL \
         FROM factory_deferred_decisions WHERE id IN ($1::uuid, $2::uuid, $3::uuid) ORDER BY id",
    )
    .bind(APPROVE_ID)
    .bind(DISMISS_ID)
    .bind(RETRY_ID)
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(stored.len(), 3);
    assert!(stored.iter().any(|row| {
        row.0 == APPROVE_ID
            && row.1 == "pending"
            && row.2 == 0
            && row.4.is_none()
            && row.5.is_none()
            && row.6.as_deref() == Some("local")
            && row.7
            && !row.8
    }));
    assert!(stored.iter().any(|row| {
        row.0 == DISMISS_ID
            && row.1 == "dismissed"
            && row.2 == 1
            && row.6.is_none()
            && !row.7
            && row.8
    }));
    assert!(stored.iter().any(|row| {
        row.0 == RETRY_ID
            && row.1 == "retry"
            && row.2 == 0
            && row.3 == 1
            && row.4.is_none()
            && row.5.is_none()
            && row.6.is_none()
            && !row.7
            && !row.8
    }));
    let approval_still_pending: bool = sqlx::query_scalar(
        "SELECT status = 'pending' FROM factory_deferred_decisions WHERE id = $1::uuid AND factory_project_id = $2",
    )
    .bind(APPROVE_ID)
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert!(
        approval_still_pending,
        "peer-project actions changed the approved decision"
    );
    let remaining_receipts: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_attention_receipts \
         WHERE org_id = 'local' AND factory_project_id = $1 AND user_id = 'local' \
           AND ((kind = 'automation-proposed' AND source_id = ANY($2::text[])) \
             OR (kind = 'automation-failed' AND source_id = $3))",
    )
    .bind(PROJECT)
    .bind(vec![APPROVE_ID, DISMISS_ID])
    .bind(RETRY_ID)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(remaining_receipts, 0);
    Ok(())
}
