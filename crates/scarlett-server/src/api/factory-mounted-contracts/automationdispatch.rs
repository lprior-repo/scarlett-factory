use super::*;

const AUTOMATION_PROJECT: &str = "a1800000-0000-4000-8000-000000000041";
const AUTOMATION_ITEM: &str = "a1810000-0000-4000-8000-000000000041";
const AUTOMATION_CARD: &str = "a1820000-0000-4000-8000-000000000041";
const AUTOMATION_REQUEST: &str = "a1830000-0000-4000-8000-000000000041";
const AUTOMATION_IDENTITY: &str = "external-orchestrator:a1830000-0000-4000-8000-000000000041";

#[tokio::test]
async fn autostart_automation_run_with_a_seated_role_persists_one_system_dispatch() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    project(&fx.pool, AUTOMATION_PROJECT).await?;
    crate::units::factory_intake_registry::registry_snapshot(&fx.pool, "local", AUTOMATION_PROJECT)
        .await?;
    card(
        &fx.pool,
        AUTOMATION_PROJECT,
        AUTOMATION_ITEM,
        AUTOMATION_CARD,
        "Automation enqueue fixture",
        "planning",
        "2026-03-07T00:00:00.250Z",
        None,
    )
    .await?;

    let seated: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM factory_board_phases \
         WHERE org_id = 'local' AND factory_project_id = $1 AND board_key = 'work' \
         AND kind = 'working' AND COALESCE(runner->>'context', 'work') = 'work')",
    )
    .bind(AUTOMATION_PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert!(
        seated,
        "the request role must be present on the project's stored board"
    );

    let (board_status, project_board) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{AUTOMATION_PROJECT}/boards/work"),
        None,
    )
    .await?;
    assert_eq!(board_status, StatusCode::OK, "{project_board}");
    assert!(
        project_board["board"]["phases"]
            .as_array()
            .is_some_and(|phases| {
                phases.iter().any(|phase| {
                    phase["key"] == "planning"
                        && phase["kind"] == "working"
                        && phase["runner"]["context"] == "work"
                        && phase["runner"]["skill"] == "factory-plan"
                })
            }),
        "the planning phase must seat the requested work role: {project_board}"
    );

    let path = format!(
        "/web/factory/projects/{AUTOMATION_PROJECT}/work-items/{AUTOMATION_CARD}/automation-runs"
    );
    let request = serde_json::json!({
        "requestId": AUTOMATION_REQUEST,
        "expectedRevision": 7,
        "role": "work",
        "skillName": "factory-plan",
        "arguments": "--fast"
    });
    let (status, accepted) = send(&router, Method::POST, &path, Some(request.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
    assert_eq!(accepted["status"], "committed");
    assert_eq!(accepted["requestId"], AUTOMATION_REQUEST);

    let ingress: Value = sqlx::query_scalar(
        "SELECT result FROM factory_rule_ingress \
         WHERE org_id = 'local' AND factory_project_id = $1 AND identity = $2",
    )
    .bind(AUTOMATION_PROJECT)
    .bind(AUTOMATION_IDENTITY)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(ingress["status"], "accepted");
    assert_eq!(ingress["itemId"], AUTOMATION_CARD);
    assert_eq!(ingress["revision"], 7);
    assert_eq!(ingress["decisions"][0]["type"], "invokeSkill");
    assert_eq!(
        ingress["decisions"][0]["idempotencyKey"],
        AUTOMATION_IDENTITY
    );
    assert_eq!(ingress["decisions"][0]["role"], "work");
    assert_eq!(ingress["decisions"][0]["skillName"], "factory-plan");
    assert_eq!(ingress["decisions"][0]["arguments"], "--fast");

    let queued: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('status', status, 'actor', actor, 'decision', decision) \
         FROM factory_deferred_decisions WHERE org_id = 'local' AND factory_project_id = $1 \
         AND work_item_id = $2 AND idempotency_key = $3",
    )
    .bind(AUTOMATION_PROJECT)
    .bind(AUTOMATION_CARD)
    .bind(AUTOMATION_IDENTITY)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(queued["status"], "pending");
    assert_eq!(
        queued["actor"],
        serde_json::json!({
            "type": "system",
            "id": "factory-external-orchestrator"
        })
    );
    assert_eq!(queued["decision"]["type"], "invokeSkill");
    assert_eq!(queued["decision"]["role"], "work");
    assert_eq!(queued["decision"]["skillName"], "factory-plan");
    assert_eq!(queued["decision"]["arguments"], "--fast");

    let (status, replayed) = send(&router, Method::POST, &path, Some(request)).await?;
    assert_eq!(status, StatusCode::OK, "{replayed}");
    assert_eq!(replayed["status"], "replayed");
    assert_eq!(replayed["requestId"], AUTOMATION_REQUEST);

    let decision_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_deferred_decisions WHERE org_id = 'local' \
         AND factory_project_id = $1 AND work_item_id = $2 AND idempotency_key = $3",
    )
    .bind(AUTOMATION_PROJECT)
    .bind(AUTOMATION_CARD)
    .bind(AUTOMATION_IDENTITY)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(decision_count, 1);
    let ingress_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_rule_ingress WHERE org_id = 'local' \
         AND factory_project_id = $1 AND identity = $2",
    )
    .bind(AUTOMATION_PROJECT)
    .bind(AUTOMATION_IDENTITY)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(ingress_count, 1);
    let audit_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM audit_events WHERE org_id = 'local' \
         AND factory_project_id = $1 AND actor_id = 'factory-external-orchestrator' \
         AND actor_type = 'system' AND action = 'factory.run.queued' \
         AND metadata->>'requestId' = $2",
    )
    .bind(AUTOMATION_PROJECT)
    .bind(AUTOMATION_REQUEST)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(audit_count, 1);
    Ok(())
}
