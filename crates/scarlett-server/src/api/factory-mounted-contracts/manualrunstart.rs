use super::*;

const PROJECT: &str = "d2810000-0000-4000-8000-000000000001";
const INSTALLATION: &str = "d2810000-0000-4000-8000-000000000002";
const REPOSITORY: &str = "d2810000-0000-4000-8000-000000000003";
const CONNECTION: &str = "d2810000-0000-4000-8000-000000000004";
const LINK: &str = "d2810000-0000-4000-8000-000000000005";
const SESSION_ROW: &str = "d2810000-0000-4000-8000-000000000006";
const WORK_ITEM: &str = "d2810000-0000-4000-8000-000000000007";
const CARD: &str = "d2810000-0000-4000-8000-000000000008";
const SESSION: &str = "d2810000-0000-4000-8000-000000000009";
const KICKOFF: &str = "d2810000-0000-4000-8000-000000000010";

async fn seed_registered_run_target(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, model_scope, \
         created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Run-start fixture', \
         'factory', now(), now())",
    )
    .bind(PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_installations \
         (id, integration_id, org_id, connected_by_user_id, external_id, account_name, \
          account_type, provider_metadata, created_at) \
         VALUES ($1::uuid, 'github', 'local', 'local', 'runstart-install', \
                 'Run-start fixture', 'Organization', '{}'::jsonb, now())",
    )
    .bind(INSTALLATION)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_repositories \
         (id, installation_id, external_id, slug, default_branch, provider_metadata, \
          created_at, updated_at) \
         VALUES ($1::uuid, $2::text, 'runstart-repo', 'fixture/run-start', 'main', \
                 '{}'::jsonb, now(), now())",
    )
    .bind(REPOSITORY)
    .bind(INSTALLATION)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         VALUES ($1::uuid, $2::uuid, 'github', $3::text, 'local', now())",
    )
    .bind(CONNECTION)
    .bind(PROJECT)
    .bind(INSTALLATION)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories \
         (id, connection_id, repository_id, branch, position, in_environment, \
          last_build_status, created_at, updated_at) \
         VALUES ($1::uuid, $2::text, $3::text, 'feature/run-start', 1, true, \
                 'configured', now(), now())",
    )
    .bind(LINK)
    .bind(CONNECTION)
    .bind(REPOSITORY)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_sessions \
         (id, session_id, project_repository_id, factory_project_id, org_id, user_id, \
          branch, base_branch, title, visibility, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3::text, $4::uuid, 'local', 'local', \
                 'feature/run-start', 'main', 'Run-start session', 'org', now(), now())",
    )
    .bind(SESSION_ROW)
    .bind(SESSION)
    .bind(LINK)
    .bind(PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_items \
         (id, org_id, factory_project_id, title, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2, 'Run-start work item', now(), now())",
    )
    .bind(WORK_ITEM)
    .bind(PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, \
          metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, 'local', $2, $3, 'work', '[\"planning\"]'::jsonb, \
                 '[{\"stage\":\"planning\",\"enteredAt\":\"2026-03-07T00:00:00.000Z\",\"by\":\"local\"}]'::jsonb, \
                 '{}'::jsonb, '{}'::jsonb, 7, 'local', now(), now(), now())",
    )
    .bind(CARD)
    .bind(PROJECT)
    .bind(WORK_ITEM)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn assigned_gpu_survives_controller_restart_and_kickoff_replay() -> TestResult {
    for (assigned, other) in [
        ("local-5090/qwen4-35b-a3b", "local-3090/qwen4-35b-a3b"),
        ("local-3090/qwen4-35b-a3b", "local-5090/qwen4-35b-a3b"),
    ] {
        let fx = fixture().await?;
        seed_registered_run_target(&fx.pool).await?;
        crate::units::factory_intake_registry::registry_snapshot(&fx.pool, "local", PROJECT)
            .await?;
        let start = format!("/web/factory/projects/{PROJECT}/runs/start");
        let overview = format!("/api/agent-controller/code/sessions/{SESSION}");
        let body = json!({
            "sessionId": SESSION, "threadTitle": "Assigned worker", "kickoffKey": KICKOFF,
            "workItem": {"id":CARD, "role":"work", "input":{
                "title":"Persisted work", "metadata":{"workerModelId":other}
            }}
        });
        for (replayed, assignment) in [(false, assigned), (true, other)] {
            sqlx::query("UPDATE factory_board_items SET metadata = jsonb_build_object('workerModelId',$2::text) WHERE id=$1::uuid")
                .bind(CARD).bind(assignment).execute(&fx.pool).await?;
            let router = integration_router(&fx, &["github"]);
            let (status, result) = send(&router, Method::POST, &start, Some(body.clone())).await?;
            assert_eq!(status, StatusCode::ACCEPTED, "{result}");
            assert_eq!(result["prepared"]["replayed"], replayed);
            let reopened = integration_router(&fx, &["github"]);
            let (status, state) = send(&reopened, Method::GET, &overview, None).await?;
            assert_eq!(status, StatusCode::OK, "{state}");
            assert_eq!(state["modelId"], assigned);
            let selection: Value = sqlx::query_scalar(
                "SELECT metadata->'factoryModelSelection' FROM mastra_threads WHERE id=$1",
            )
            .bind(SESSION)
            .fetch_one(&fx.pool)
            .await?;
            assert_eq!(selection, json!({"kind":"model"}));
        }
    }
    Ok(())
}

#[tokio::test]
async fn manual_run_start_persists_registered_session_and_schedules_work_without_dispatch()
-> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    crate::units::factory_intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let router = integration_router(&fx, &["github"]);

    let (status, response) = send(
        &router,
        Method::POST,
        &format!("/web/factory/projects/{PROJECT}/runs/start"),
        Some(json!({
            "sessionId": SESSION,
            "threadTitle": "Local scheduled run",
            "kickoffKey": KICKOFF,
            "workItem": {
                "id": CARD,
                "role": "work",
                "input": {"title": "Already persisted target"}
            }
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{response}");
    let prepared = &response["prepared"];
    assert_eq!(prepared["workItemId"], CARD);
    assert_eq!(prepared["threadId"], SESSION);
    assert_eq!(prepared["sessionId"], SESSION);
    assert_eq!(prepared["branch"], "feature/run-start");
    assert_eq!(prepared["kickoffStatus"], "sent");
    assert_eq!(prepared["replayed"], false);
    let binding = prepared["bindingId"]
        .as_str()
        .ok_or("prepared response omitted binding id")?;

    let binding_row: (String, String, String, String, String, String) = sqlx::query_as(
        "SELECT work_item_id, role, thread_id, resource_id, session_id, status \
         FROM factory_run_bindings WHERE id::text = $1 AND org_id = 'local' \
           AND factory_project_id = $2",
    )
    .bind(binding)
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        binding_row,
        (
            CARD.to_owned(),
            "work".to_owned(),
            SESSION.to_owned(),
            PROJECT.to_owned(),
            SESSION.to_owned(),
            "active".to_owned()
        )
    );

    let scheduled: (String, Option<String>, String, String) = sqlx::query_as(
        "SELECT status, message, kickoff_key, binding_id FROM factory_pending_starts \
         WHERE org_id = 'local' AND factory_project_id = $1 AND kickoff_key = $2",
    )
    .bind(PROJECT)
    .bind(KICKOFF)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        scheduled,
        (
            "sent".to_owned(),
            None,
            KICKOFF.to_owned(),
            binding.to_owned()
        )
    );

    let (board_sessions, thread_resource, thread_title, thread_work_item): (
        Value,
        String,
        String,
        Option<String>,
    ) = sqlx::query_as(
        "SELECT b.sessions::jsonb, t.\"resourceId\", t.title, \
                t.metadata->>'factoryWorkItemId' \
         FROM factory_board_items b JOIN mastra_threads t ON t.id = $3 \
         WHERE b.id::text = $1 AND b.org_id = 'local' AND b.factory_project_id = $2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .bind(SESSION)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(board_sessions["work"]["sessionId"], SESSION);
    assert_eq!(board_sessions["work"]["branch"], "feature/run-start");
    assert_eq!(thread_resource, PROJECT);
    assert_eq!(thread_title, "Local scheduled run");
    assert_eq!(thread_work_item.as_deref(), Some(CARD));

    let open_runs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_open_runs WHERE org_id = 'local' AND factory_project_id = $1",
    )
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(open_runs, 0);
    Ok(())
}
