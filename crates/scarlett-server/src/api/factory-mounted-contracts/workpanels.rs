use super::*;

#[path = "automationdispatch.rs"]
mod automationdispatch;

const PROJECT: &str = "a1000000-0000-4000-8000-000000000041";
const OTHER_PROJECT: &str = "a1000000-0000-4000-8000-000000000042";
const WORK_ITEM: &str = "a1100000-0000-4000-8000-000000000041";
const CARD: &str = "a1200000-0000-4000-8000-000000000041";

fn session_repository_router(fx: &Fixture) -> Router {
    let mut storage =
        crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.integrations = &["github"];
    storage.native_features = true;
    storage.session_repository_registered = true;
    let (_shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    crate::units::router(
        storage,
        std::sync::Arc::default(),
        std::sync::Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        crate::units::DispatchRuntime::new(fx.pool.clone(), shutdown_rx),
    )
}

async fn project(pool: &sqlx::PgPool, id: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, 'local', 'owner', 'Mounted work item routes', \
                 '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn card(
    pool: &sqlx::PgPool,
    project_id: &str,
    item_id: &str,
    card_id: &str,
    title: &str,
    stage: &str,
    created_at: &str,
    source: Option<Value>,
) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_work_items (id, org_id, factory_project_id, title, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2, $3, $4::timestamptz, $4::timestamptz)",
    )
    .bind(item_id)
    .bind(project_id)
    .bind(title)
    .bind(created_at)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items (id, org_id, factory_project_id, work_item_id, board, \
         stages, stage_history, sessions, metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, 'local', $2, $3, 'work', $4::jsonb, $5::jsonb, '{}'::jsonb, \
                 '{}'::jsonb, 7, 'human-owner', $6::timestamptz, $6::timestamptz, $6::timestamptz)",
    )
    .bind(card_id)
    .bind(project_id)
    .bind(item_id)
    .bind(serde_json::json!([stage]))
    .bind(if stage == "done" {
        serde_json::json!([{"stage":"done","enteredAt":"2026-03-12T10:00:00.250Z","by":"reviewer"}])
    } else {
        serde_json::json!([{"stage":stage,"enteredAt":created_at,"by":"human-owner"}])
    })
    .bind(created_at)
    .execute(pool)
    .await?;
    if let Some(source) = source {
        sqlx::query(
            "INSERT INTO factory_work_item_sources (id, org_id, factory_project_id, work_item_id, \
             provider, integration_id, source_type, external_id, key, labels, author, metadata, \
             role, created_at, updated_at) \
             VALUES (gen_random_uuid(), 'local', $1, $2, 'github', 'github', 'issue', $3, '#41', \
                     $4::jsonb, $5, $6::jsonb, 'origin', $7::timestamptz, $7::timestamptz)",
        )
        .bind(project_id)
        .bind(item_id)
        .bind(format!("issue:{item_id}"))
        .bind(&source["labels"])
        .bind(source["author"].as_str())
        .bind(&source)
        .bind(created_at)
        .execute(pool)
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn missing_factory_model_explains_planning_and_preserves_the_intake_revision() -> TestResult {
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        return run_with_provider("", "").await;
    }
    let fx = fixture().await?;
    let router = session_repository_router(&fx);
    project(&fx.pool, PROJECT).await?;
    crate::units::factory_intake_registry::seed_new_project(&fx.pool, "local", PROJECT).await?;
    card(
        &fx.pool,
        PROJECT,
        WORK_ITEM,
        CARD,
        "Unconfigured factory",
        "intake",
        "2026-03-10T00:00:00Z",
        None,
    )
    .await?;
    let path = format!("/web/factory/projects/{PROJECT}/work-items/{CARD}/transition");
    let placement = |stage: &str| {
        json!({
            "board": "work", "stage": stage, "expectedRevision": 7,
            "requestId": uuid::Uuid::new_v4().to_string(), "cause": "Manual board move"
        })
    };
    let (status, body) = send(&router, Method::POST, &path, Some(placement("planning"))).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"], "factory_transition_unavailable");
    let message = body["message"].as_str().ok_or("no setup instructions")?;
    assert!(
        message.contains("Settings") && message.contains("Models"),
        "{body}"
    );
    let (status, body) = send(&router, Method::POST, &path, Some(placement("done"))).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"]["stage"], "done");
    assert_eq!(body["result"]["revision"], 8);
    Ok(())
}

#[tokio::test]
async fn activity_reports_created_and_last_done_events_from_project_cards() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    project(&fx.pool, PROJECT).await?;
    crate::units::factory_intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    card(
        &fx.pool,
        PROJECT,
        WORK_ITEM,
        CARD,
        "Completed fixture issue",
        "done",
        "2026-03-07T00:00:00.250Z",
        Some(serde_json::json!({"labels":["Bug"],"author":"Fixture Author","assignees":["Reviewer"],"factoryAuthored":true})),
    )
    .await?;

    let (status, activity) = send(
        &router,
        Method::GET,
        &format!(
            "/web/factory/projects/{PROJECT}/work-items/activity?since=2026-03-07T00:00:00.250Z"
        ),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{activity}");
    assert_eq!(activity["total"], 1);
    assert_eq!(
        activity["createdAt"],
        serde_json::json!(["2026-03-07T00:00:00.250Z"])
    );
    assert_eq!(
        activity["doneAt"],
        serde_json::json!(["2026-03-12T10:00:00.250Z"])
    );
    Ok(())
}

#[tokio::test]
async fn filter_options_include_real_source_people_and_human_actors() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    project(&fx.pool, PROJECT).await?;
    card(
        &fx.pool,
        PROJECT,
        WORK_ITEM,
        CARD,
        "Filter option fixture",
        "planning",
        "2026-03-07T00:00:00.250Z",
        Some(serde_json::json!({"labels":["Zebra","bug"],"author":"Fixture Author","assignees":["Reviewer"]})),
    )
    .await?;
    project(&fx.pool, OTHER_PROJECT).await?;
    card(
        &fx.pool,
        OTHER_PROJECT,
        "a1100000-0000-4000-8000-000000000042",
        "a1200000-0000-4000-8000-000000000042",
        "Out-of-scope filter option fixture",
        "planning",
        "2026-03-08T00:00:00.250Z",
        Some(serde_json::json!({"labels":["out-of-scope"],"author":"Out of Scope Author"})),
    )
    .await?;
    sqlx::query(
        "UPDATE factory_board_items SET sessions = $2::jsonb WHERE id = $1::uuid",
    )
    .bind(CARD)
    .bind(serde_json::json!({"work":{"sessionId":"filter-options-session","startedBy":"reviewer"}}))
    .execute(&fx.pool)
    .await?;

    let (status, options) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/work-items/filter-options?since=invalid&limit=0"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{options}");
    assert_eq!(options["labels"], serde_json::json!(["bug", "Zebra"]));
    assert_eq!(
        options["people"],
        serde_json::json!([
            {"id":"github:fixture author","name":"Fixture Author","source":"github"},
            {"id":"github:reviewer","name":"Reviewer","source":"github"}
        ])
    );
    assert_eq!(
        options["actorIds"],
        serde_json::json!(["human-owner", "reviewer"])
    );
    Ok(())
}

#[tokio::test]
async fn starters_count_a_real_untriaged_bug_on_the_seeded_work_board() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    project(&fx.pool, PROJECT).await?;
    crate::units::factory_intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let initial: String = sqlx::query_scalar(
        "SELECT phase_key FROM factory_board_phases WHERE org_id = 'local' \
         AND factory_project_id = $1 AND board_key = 'work' AND kind = 'resting' \
         ORDER BY position LIMIT 1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    card(
        &fx.pool,
        PROJECT,
        WORK_ITEM,
        CARD,
        "Untriaged bug fixture",
        &initial,
        "2026-03-07T00:00:00.250Z",
        Some(serde_json::json!({"labels":["bug"],"author":"Fixture Author"})),
    )
    .await?;

    let (status, counts) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/work-items/starters"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{counts}");
    assert_eq!(counts["untriaged"], 1);
    assert_eq!(counts["unplannedBugs"], 1);
    Ok(())
}

#[tokio::test]
async fn session_repository_returns_card_specific_unlinked_reason() -> TestResult {
    let fx = fixture().await?;
    let router = session_repository_router(&fx);
    project(&fx.pool, PROJECT).await?;
    card(
        &fx.pool,
        PROJECT,
        WORK_ITEM,
        CARD,
        "Repository-less fixture",
        "planning",
        "2026-03-07T00:00:00.250Z",
        None,
    )
    .await?;

    let (status, repository) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{PROJECT}/work-items/{CARD}/session-repository"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{repository}");
    assert_eq!(repository["status"], "unlinked");
    assert_eq!(
        repository["hint"],
        "Factory project has no linked source-control repository."
    );
    project(&fx.pool, OTHER_PROJECT).await?;
    let (status, other_project) = send(
        &router,
        Method::GET,
        &format!("/web/factory/projects/{OTHER_PROJECT}/work-items/{CARD}/session-repository"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{other_project}");
    Ok(())
}

#[tokio::test]
async fn automation_run_rejects_an_unseated_role_without_enqueuing_work() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    project(&fx.pool, PROJECT).await?;
    crate::units::factory_intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    card(
        &fx.pool,
        PROJECT,
        WORK_ITEM,
        CARD,
        "Automation fixture",
        "planning",
        "2026-03-07T00:00:00.250Z",
        None,
    )
    .await?;

    let (status, response) = send(
        &router,
        Method::POST,
        &format!("/web/factory/projects/{PROJECT}/work-items/{CARD}/automation-runs"),
        Some(serde_json::json!({
            "requestId":"a1300000-0000-4000-8000-000000000041",
            "expectedRevision":7,
            "role":"not-a-board-role",
            "skillName":"fixture-skill",
            "arguments":"{}"
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    assert_eq!(response["error"], "invalid_automation_run_request");
    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_deferred_decisions WHERE org_id = 'local' \
         AND factory_project_id = $1 AND work_item_id = $2",
    )
    .bind(PROJECT)
    .bind(CARD)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(queued, 0);
    Ok(())
}

#[tokio::test]
async fn manual_run_start_stops_at_missing_source_session_without_dispatch() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    project(&fx.pool, PROJECT).await?;

    let (status, response) = send(
        &router,
        Method::POST,
        &format!("/web/factory/projects/{PROJECT}/runs/start"),
        Some(serde_json::json!({
            "sessionId":"a1400000-0000-4000-8000-000000000041",
            "threadTitle":"Local mounted route evidence",
            "kickoffKey":"a1500000-0000-4000-8000-000000000041",
            "workItem":{
                "id":CARD,
                "role":"work",
                "input":{"title":"No remote dispatch"}
            }
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{response}");
    assert_eq!(response["error"], "internal_error");
    assert_eq!(
        response["message"],
        "Factory source control storage is unavailable"
    );
    let started: i64 =
        sqlx::query_scalar("SELECT count(*) FROM factory_open_runs WHERE kickoff_id = $1")
            .bind("a1500000-0000-4000-8000-000000000041")
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(started, 0);
    Ok(())
}
