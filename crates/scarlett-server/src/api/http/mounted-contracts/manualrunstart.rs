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
const SECOND_WORK_ITEM: &str = "d2810000-0000-4000-8000-000000000011";
const SECOND_CARD: &str = "d2810000-0000-4000-8000-000000000012";
const SECOND_PROJECT: &str = "d2810000-0000-4000-8000-000000000013";
const SECOND_CONNECTION: &str = "d2810000-0000-4000-8000-000000000014";
const SECOND_LINK: &str = "d2810000-0000-4000-8000-000000000015";
const SECOND_SESSION_ROW: &str = "d2810000-0000-4000-8000-000000000016";
const SECOND_SESSION: &str = "d2810000-0000-4000-8000-000000000017";
const THIRD_WORK_ITEM: &str = "d2810000-0000-4000-8000-000000000018";
const THIRD_CARD: &str = "d2810000-0000-4000-8000-000000000019";
const ALT_SESSION_ROW: &str = "d2810000-0000-4000-8000-000000000020";
const ALT_SESSION: &str = "d2810000-0000-4000-8000-000000000021";

async fn seed_alternate_card(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_work_items \
         (id, org_id, factory_project_id, title, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2, 'Alternate work item', now(), now())",
    )
    .bind(SECOND_WORK_ITEM)
    .bind(PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, \
          metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, 'local', $2, $3, 'work', '[\"planning\"]'::jsonb, \
                 '[{\"stage\":\"planning\",\"enteredAt\":\"2026-03-07T00:00:00.000Z\",\"by\":\"local\"}]'::jsonb, \
                 '{}'::jsonb, '{\"flowItem\":\"feature\",\"planType\":\"planned\"}'::jsonb, 1, 'local', now(), now(), now())",
    )
    .bind(SECOND_CARD)
    .bind(PROJECT)
    .bind(SECOND_WORK_ITEM)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_second_project(pool: &sqlx::PgPool) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, \
         created_at, updated_at) VALUES ($1::uuid, 'local', 'local', 'Second run-start fixture', \
         'factory', now(), now())",
    )
    .bind(SECOND_PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) \
         VALUES ($1::uuid, $2::uuid, 'github', $3::text, 'local', now())",
    )
    .bind(SECOND_CONNECTION)
    .bind(SECOND_PROJECT)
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
    .bind(SECOND_LINK)
    .bind(SECOND_CONNECTION)
    .bind(REPOSITORY)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_sessions \
         (id, session_id, project_repository_id, factory_project_id, org_id, user_id, \
          branch, base_branch, title, visibility, created_at, updated_at) \
         VALUES ($1::uuid, $2, $3::text, $4::uuid, 'local', 'local', \
                 'feature/run-start', 'main', 'Second run-start session', 'org', now(), now())",
    )
    .bind(SECOND_SESSION_ROW)
    .bind(SECOND_SESSION)
    .bind(SECOND_LINK)
    .bind(SECOND_PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_work_items \
         (id, org_id, factory_project_id, title, created_at, updated_at) \
         VALUES ($1::uuid, 'local', $2, 'Second project work item', now(), now())",
    )
    .bind(THIRD_WORK_ITEM)
    .bind(SECOND_PROJECT)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, \
          metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, 'local', $2, $3, 'work', '[\"planning\"]'::jsonb, \
                 '[{\"stage\":\"planning\",\"enteredAt\":\"2026-03-07T00:00:00.000Z\",\"by\":\"local\"}]'::jsonb, \
                 '{}'::jsonb, '{\"flowItem\":\"feature\",\"planType\":\"planned\"}'::jsonb, 1, 'local', now(), now(), now())",
    )
    .bind(THIRD_CARD)
    .bind(SECOND_PROJECT)
    .bind(THIRD_WORK_ITEM)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_registered_run_target(pool: &sqlx::PgPool) -> TestResult {
    seed_scoped_run_target(pool, "local", "local").await
}

async fn seed_scoped_run_target(pool: &sqlx::PgPool, org: &str, user: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, model_scope, \
         created_at, updated_at) VALUES ($1::uuid, $2, $3, 'Run-start fixture', \
         'factory', now(), now())",
    )
    .bind(PROJECT)
    .bind(org)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_installations \
         (id, integration_id, org_id, connected_by_user_id, external_id, account_name, \
          account_type, provider_metadata, created_at) \
         VALUES ($1::uuid, 'github', $2, $3, 'runstart-install', \
                 'Run-start fixture', 'Organization', '{}'::jsonb, now())",
    )
    .bind(INSTALLATION)
    .bind(org)
    .bind(user)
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
         VALUES ($1::uuid, $2::uuid, 'github', $3::text, $4, now())",
    )
    .bind(CONNECTION)
    .bind(PROJECT)
    .bind(INSTALLATION)
    .bind(user)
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
         VALUES ($1::uuid, $2, $3::text, $4::uuid, $5, $6, \
                 'feature/run-start', 'main', 'Run-start session', 'org', now(), now())",
    )
    .bind(SESSION_ROW)
    .bind(SESSION)
    .bind(LINK)
    .bind(PROJECT)
    .bind(org)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO source_control_sessions
           (id, session_id, project_repository_id, factory_project_id, org_id, user_id,
            branch, base_branch, title, visibility, created_at, updated_at)
           VALUES ($1::uuid, $2, $3::text, $4::uuid, $5, $6,
                   'feature/run-start-alt', 'main', 'Alternate attempt session', 'org', now(), now())"#,
    )
    .bind(ALT_SESSION_ROW)
    .bind(ALT_SESSION)
    .bind(LINK)
    .bind(PROJECT)
    .bind(org)
    .bind(user)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO factory_work_items
           (id, org_id, factory_project_id, title, created_at, updated_at)
           VALUES ($1::uuid, $3, $2, 'Run-start work item', now(), now())"#,
    )
    .bind(WORK_ITEM)
    .bind(PROJECT)
    .bind(org)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id, org_id, factory_project_id, work_item_id, board, stages, stage_history, sessions, \
          metadata, revision, created_by, created_at, updated_at, changed_at) \
         VALUES ($1::uuid, $4, $2, $3, 'work', '[\"planning\"]'::jsonb, \
                 '[{\"stage\":\"planning\",\"enteredAt\":\"2026-03-07T00:00:00.000Z\",\"by\":\"fixture\"}]'::jsonb, \
                 '{}'::jsonb, '{\"flowItem\":\"feature\",\"planType\":\"planned\"}'::jsonb, 7, $5, now(), now(), now())",
    )
    .bind(CARD)
    .bind(PROJECT)
    .bind(WORK_ITEM)
    .bind(org)
    .bind(user)
    .execute(pool)
    .await?;
    Ok(())
}

#[path = "manualrunstart-signed.rs"]
mod signed;

#[tokio::test]
async fn assigned_gpu_survives_controller_restart_and_kickoff_replay() -> TestResult {
    for (assigned, other) in [
        ("local-5090/qwen4-35b-a3b", "local-3090/qwen4-35b-a3b"),
        ("local-3090/qwen4-35b-a3b", "local-5090/qwen4-35b-a3b"),
    ] {
        let fx = fixture().await?;
        seed_registered_run_target(&fx.pool).await?;
        crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT)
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
            sqlx::query("UPDATE factory_board_items SET metadata = metadata || jsonb_build_object('workerModelId',$2::text) WHERE id=$1::uuid")
                .bind(CARD).bind(assignment).execute(&fx.pool).await?;
            let router = integration_router(&fx, &["github"]);
            let (status, result) = send(&router, Method::POST, &start, Some(body.clone())).await?;
            assert_eq!(status, StatusCode::ACCEPTED, "{result}");
            assert_eq!(result["prepared"]["replayed"], replayed);
            let reopened = integration_router(&fx, &["github"]);
            let (status, _, bytes) = raw_project(&reopened, Method::GET, &overview, Some(PROJECT), None).await?;
            let state: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(status, StatusCode::OK, "{state}");
            assert_eq!(state["modelId"], assigned);
            let selection: Value = sqlx::query_scalar(
                "SELECT metadata->'factoryModelSelection' FROM scarlett_threads WHERE id=$1",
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
async fn private_session_keeps_its_owner_scope_when_a_run_starts() -> TestResult {
    for restarted in [false, true] {
        let fx = fixture().await?;
        seed_registered_run_target(&fx.pool).await?;
        crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT)
            .await?;
        let mut router = integration_router(&fx, &["github"]);
        let session = "d2810000-0000-4000-8000-000000000022";
        let (status, created) = send(
            &router,
            Method::POST,
            &format!("/web/source-control/projects/{LINK}/sessions"),
            Some(json!({"sessionId":session,"baseBranch":"main","visibility":"private"})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        if restarted {
            router = integration_router(&fx, &["github"]);
        }
        let (status, started) = send(
            &router,
            Method::POST,
            &format!("/web/factory/projects/{PROJECT}/runs/start"),
            Some(json!({
                "sessionId": session, "threadTitle": "Private run", "kickoffKey": KICKOFF,
                "workItem": {"id":CARD, "role":"work", "input":{"title":"Private work"}}
            })),
        )
        .await?;
        assert_eq!(
            status,
            StatusCode::ACCEPTED,
            "restarted={restarted}: {started}"
        );
        let resource: String =
            sqlx::query_scalar("SELECT \"resourceId\" FROM scarlett_threads WHERE id = $1")
                .bind(session)
                .fetch_one(&fx.pool)
                .await?;
        assert_eq!(resource, "local", "restarted={restarted}");
    }
    Ok(())
}

#[tokio::test]
async fn manual_start_refuses_a_paused_goal_before_registering_the_kickoff() -> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let router = integration_router(&fx, &["github"]);
    let path = format!("/web/factory/projects/{PROJECT}/runs/start");
    let body = json!({"sessionId":SESSION,"threadTitle":"Budget check","kickoffKey":KICKOFF,
        "workItem":{"id":CARD,"role":"work","input":{"title":"Budget check"}}});
    sqlx::query("UPDATE factory_board_items SET metadata=$3 WHERE id=$1::uuid AND org_id='local' AND factory_project_id=$2")
        .bind(CARD).bind(PROJECT).bind(json!({"flowItem":"feature","planType":"planned","objectiveId":"objective"}))
        .execute(&fx.pool).await?;
    sqlx::query("INSERT INTO factory_goal_budget_states (org_id,project_id,goal_id,status,approval_id,blocked_work_item_id)
                 VALUES ('local',$1::uuid,'objective','needs_owner',gen_random_uuid(),'other')")
        .bind(PROJECT).execute(&fx.pool).await?;
    let (status, refusal) = send(&router, Method::POST, &path, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refusal}");
    let starts: i64 = sqlx::query_scalar("SELECT count(*) FROM factory_pending_starts WHERE kickoff_key=$1")
        .bind(KICKOFF).fetch_one(&fx.pool).await?;
    assert_eq!(starts, 0);
    sqlx::query("UPDATE factory_goal_budget_states SET status='active' WHERE project_id=$1::uuid AND goal_id='objective'")
        .bind(PROJECT).execute(&fx.pool).await?;
    let (status, prepared) = send(&router, Method::POST, &path, Some(body)).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{prepared}");
    assert_eq!(prepared["prepared"]["replayed"], false);
    Ok(())
}

#[tokio::test]
async fn manual_start_refuses_missing_classification_and_replays_admitted_work() -> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let router = integration_router(&fx, &["github"]);
    let start = format!("/web/factory/projects/{PROJECT}/runs/start");
    let body = json!({"sessionId":SESSION,"threadTitle":"Classified work","kickoffKey":KICKOFF,
        "workItem":{"id":CARD,"role":"work","input":{"title":"Classified work"}}});
    sqlx::query("UPDATE factory_board_items SET metadata='{}' WHERE id=$1::uuid AND org_id='local' AND factory_project_id=$2")
        .bind(CARD).bind(PROJECT).execute(&fx.pool).await?;
    let (status, refused) = send(&router, Method::POST, &start, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert!(refused["message"].as_str().unwrap_or_default().contains("classifications"));
    sqlx::query("UPDATE factory_board_items SET metadata=$3 WHERE id=$1::uuid AND org_id='local' AND factory_project_id=$2")
        .bind(CARD).bind(PROJECT).bind(json!({"flowItem":"feature","planType":"planned"})).execute(&fx.pool).await?;
    let (status, accepted) = send(&router, Method::POST, &start, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{accepted}");
    sqlx::query("UPDATE factory_board_items SET metadata='{}' WHERE id=$1::uuid AND org_id='local' AND factory_project_id=$2")
        .bind(CARD).bind(PROJECT).execute(&fx.pool).await?;
    let (status, replay) = send(&router, Method::POST, &start, Some(body)).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{replay}");
    assert_eq!(replay["prepared"]["bindingId"], accepted["prepared"]["bindingId"]);
    assert_eq!(replay["prepared"]["replayed"], true);
    Ok(())
}

#[tokio::test]
async fn manual_run_start_replays_only_the_same_launch_attempt_and_scope() -> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let start = format!("/web/factory/projects/{PROJECT}/runs/start");
    let router = integration_router(&fx, &["github"]);
    let body = json!({
        "sessionId": SESSION,
        "threadTitle": "Initial title",
        "kickoffKey": KICKOFF,
        "workItem": {"id": CARD, "role":"work", "input":{"title":"Same launch"}}
    });
    let (status, first) = send(&router, Method::POST, &start, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    assert_eq!(first["prepared"]["replayed"], false);
    let binding = first["prepared"]["bindingId"]
        .as_str()
        .ok_or("first start omitted its binding")?
        .to_owned();
    let (status, same) = send(&router, Method::POST, &start, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{same}");
    assert_eq!(same["prepared"]["replayed"], true);
    assert_eq!(same["prepared"]["bindingId"], binding);

    let (status, changed_scope) = send(
        &router,
        Method::POST,
        &start,
        Some(json!({
            "sessionId": ALT_SESSION,
            "threadTitle": "Other attempt",
            "kickoffKey": KICKOFF,
            "workItem": {"id": CARD, "role":"work", "input":{"title":"Same launch"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{changed_scope}");

    let (active, pending): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM factory_run_bindings WHERE org_id='local' \
             AND factory_project_id=$1 AND status='active'), \
                (SELECT count(*) FROM factory_pending_starts WHERE org_id='local' \
             AND factory_project_id=$1 AND kickoff_key=$2)",
    )
    .bind(PROJECT)
    .bind(KICKOFF)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(active, 1);
    assert_eq!(pending, 1);
    Ok(())
}

#[tokio::test]
async fn manual_run_start_rejects_kickoff_key_reused_by_another_project() -> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    seed_second_project(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", SECOND_PROJECT)
        .await?;
    let router = integration_router(&fx, &["github"]);
    let first = format!("/web/factory/projects/{PROJECT}/runs/start");
    let second = format!("/web/factory/projects/{SECOND_PROJECT}/runs/start");
    let (status, body) = send(
        &router,
        Method::POST,
        &first,
        Some(json!({
            "sessionId": SESSION, "threadTitle": "First project", "kickoffKey": KICKOFF,
            "workItem": {"id": CARD, "role":"work", "input":{"title":"First"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let (status, conflict) = send(
        &router,
        Method::POST,
        &second,
        Some(json!({
            "sessionId": SECOND_SESSION, "threadTitle": "Second project", "kickoffKey": KICKOFF,
            "workItem": {"id": THIRD_CARD, "role":"work", "input":{"title":"Second"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{conflict}");
    let rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM factory_pending_starts WHERE kickoff_key=$1")
            .bind(KICKOFF)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(rows, 1);
    Ok(())
}

#[tokio::test]
async fn manual_run_start_rejects_kickoff_replay_for_a_different_work_item() -> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    seed_alternate_card(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let router = integration_router(&fx, &["github"]);
    let start = format!("/web/factory/projects/{PROJECT}/runs/start");
    let (status, first) = send(
        &router,
        Method::POST,
        &start,
        Some(json!({
            "sessionId": SESSION, "threadTitle": "First item", "kickoffKey": KICKOFF,
            "workItem": {"id": CARD, "role":"work", "input":{"title":"First"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    let (status, conflict) = send(
        &router,
        Method::POST,
        &start,
        Some(json!({
            "sessionId": SESSION, "threadTitle": "Another item", "kickoffKey": KICKOFF,
            "workItem": {"id": SECOND_CARD, "role":"work", "input":{"title":"Second"}}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{conflict}");
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_pending_starts WHERE org_id='local' \
         AND factory_project_id=$1 AND kickoff_key=$2",
    )
    .bind(PROJECT)
    .bind(KICKOFF)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(rows, 1);
    Ok(())
}

#[tokio::test]
async fn manual_run_start_persists_registered_session_and_schedules_work_without_dispatch()
-> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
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
         FROM factory_board_items b JOIN scarlett_threads t ON t.id = $3 \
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

#[tokio::test]
async fn manual_run_start_replays_durable_receipt_after_binding_completion() -> TestResult {
    durable_receipt_replay(&fixture().await?).await
}

#[tokio::test]
async fn manual_run_start_rejects_older_completed_key_after_schema_upgrade() -> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let start = format!("/web/factory/projects/{PROJECT}/runs/start");
    let body = json!({
        "sessionId": SESSION,
        "threadTitle": "Legacy run",
        "kickoffKey": KICKOFF,
        "workItem": {"id": CARD, "role":"work", "input":{"title":"Legacy payload"}}
    });
    let router = integration_router(&fx, &["github"]);
    let (status, first) = send(&router, Method::POST, &start, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    let binding = first["prepared"]["bindingId"]
        .as_str()
        .ok_or("first start omitted its binding")?
        .to_owned();
    let revision: i64 = sqlx::query_scalar(
        "SELECT revision::bigint FROM factory_board_items \
         WHERE id::text=$1 AND org_id='local' AND factory_project_id=$2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    sqlx::query(
        "ALTER TABLE public.factory_pending_starts \
         DROP COLUMN request_fingerprint, DROP COLUMN prepared_response",
    )
    .execute(&fx.pool)
    .await?;
    let outcome = crate::fresh_schema::ensure_public_schema(&mut *fx.pool.acquire().await?).await?;
    assert!(matches!(
        outcome,
        crate::fresh_schema::StartupSchemaOutcome::AlreadyPresent { .. }
    ));
    sqlx::query(
        "UPDATE factory_run_bindings SET status='revoked', revoked_at=now() \
         WHERE id::text=$1 AND org_id='local' AND factory_project_id=$2",
    )
    .bind(&binding)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    let router = integration_router(&fx, &["github"]);
    let (status, conflict) = send(&router, Method::POST, &start, Some(body)).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["error"], "legacy_run_start_conflict");
    assert_eq!(
        conflict["message"],
        crate::units::manual_run_start::OLDER_CONFLICT_MESSAGE
    );
    let (stored_revision, bindings, starts): (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT revision::bigint FROM factory_board_items \
                    WHERE id::text=$1 AND org_id='local' AND factory_project_id=$2), \
                (SELECT count(*) FROM factory_run_bindings \
                    WHERE org_id='local' AND factory_project_id=$2), \
                (SELECT count(*) FROM factory_pending_starts \
                    WHERE org_id='local' AND factory_project_id=$2 AND kickoff_key=$3)",
    )
    .bind(CARD)
    .bind(PROJECT)
    .bind(KICKOFF)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored_revision, revision);
    assert_eq!(bindings, 1);
    assert_eq!(starts, 1);
    Ok(())
}

async fn durable_receipt_replay(fx: &Fixture) -> TestResult {
    seed_registered_run_target(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let router = integration_router(fx, &["github"]);
    let start = format!("/web/factory/projects/{PROJECT}/runs/start");
    let body = json!({
        "sessionId": SESSION,
        "threadTitle": "Durable run",
        "kickoffKey": KICKOFF,
        "workItem": {"id": CARD, "role":"work", "input":{"title":"Durable payload"}}
    });
    let (status, first) = send(&router, Method::POST, &start, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");
    let binding = first["prepared"]["bindingId"]
        .as_str()
        .ok_or("first start omitted its binding")?
        .to_owned();
    let revision = first["prepared"]["revision"]
        .as_i64()
        .ok_or("first start omitted its revision")?;
    sqlx::query(
        "UPDATE factory_run_bindings SET status='revoked', revoked_at=now() \
         WHERE id::text=$1 AND org_id='local' AND factory_project_id=$2",
    )
    .bind(&binding)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        "UPDATE factory_board_items SET revision=revision+1 \
         WHERE id::text=$1 AND org_id='local' AND factory_project_id=$2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .execute(&fx.pool)
    .await?;
    let edited_thread: Value = sqlx::query_scalar(
        "UPDATE scarlett_threads AS t SET title = $2 WHERE id = $1 RETURNING to_jsonb(t)",
    )
    .bind(SESSION)
    .bind("Edited title after kickoff")
    .fetch_one(&fx.pool)
    .await?;

    let replay_router = integration_router(fx, &["github"]);
    let (status, replay) = send(&replay_router, Method::POST, &start, Some(body)).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{replay}");
    assert_eq!(replay["prepared"]["replayed"], true);
    assert_eq!(replay["prepared"]["bindingId"], binding);
    assert_eq!(replay["prepared"]["revision"].as_i64(), Some(revision));
    let thread_after_replay: Value =
        sqlx::query_scalar("SELECT to_jsonb(t) FROM scarlett_threads t WHERE id = $1")
            .bind(SESSION)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(thread_after_replay, edited_thread);
    let card_revision: i64 = sqlx::query_scalar(
        "SELECT revision::bigint FROM factory_board_items \
         WHERE id::text = $1 AND org_id = 'local' AND factory_project_id = $2",
    )
    .bind(CARD)
    .bind(PROJECT)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(card_revision, revision + 1);
    let (active, pending): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM factory_run_bindings \
           WHERE org_id='local' AND factory_project_id=$1 AND status='active'), \
                (SELECT count(*) FROM factory_pending_starts \
           WHERE org_id='local' AND factory_project_id=$1 AND kickoff_key=$2)",
    )
    .bind(PROJECT)
    .bind(KICKOFF)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!((active, pending), (0, 1));
    Ok(())
}

#[tokio::test]
async fn manual_run_start_rejects_changed_payload_for_the_same_kickoff_key() -> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let router = integration_router(&fx, &["github"]);
    let start = format!("/web/factory/projects/{PROJECT}/runs/start");
    let body = json!({
        "sessionId": SESSION,
        "threadTitle": "Original title",
        "kickoffKey": KICKOFF,
        "workItem": {"id": CARD, "role":"work", "input":{"title":"Original payload"}}
    });
    let (status, first) = send(&router, Method::POST, &start, Some(body.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{first}");

    let mut changed_input = body.clone();
    changed_input["workItem"]["input"]["title"] = json!("Changed payload");
    let (status, conflict) = send(&router, Method::POST, &start, Some(changed_input)).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{conflict}");

    let mut changed_title = body.clone();
    changed_title["threadTitle"] = json!("Changed title");
    let (status, conflict) = send(&router, Method::POST, &start, Some(changed_title)).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{conflict}");

    let (status, replay) = send(&router, Method::POST, &start, Some(body)).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{replay}");
    assert_eq!(replay["prepared"]["replayed"], true);
    assert_eq!(
        replay["prepared"]["bindingId"],
        first["prepared"]["bindingId"]
    );
    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM factory_pending_starts \
         WHERE org_id='local' AND factory_project_id=$1 AND kickoff_key=$2",
    )
    .bind(PROJECT)
    .bind(KICKOFF)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(rows, 1);
    Ok(())
}

#[tokio::test]
async fn manual_run_start_concurrent_same_key_requests_share_one_receipt() -> TestResult {
    let fx = fixture().await?;
    seed_registered_run_target(&fx.pool).await?;
    crate::units::intake_registry::registry_snapshot(&fx.pool, "local", PROJECT).await?;
    let first_router = integration_router(&fx, &["github"]);
    let second_router = integration_router(&fx, &["github"]);
    let start = format!("/web/factory/projects/{PROJECT}/runs/start");
    let body = json!({
        "sessionId": SESSION,
        "threadTitle": "Concurrent run",
        "kickoffKey": KICKOFF,
        "workItem": {"id": CARD, "role":"work", "input":{"title":"Concurrent payload"}}
    });
    let (first, second) = tokio::join!(
        send(&first_router, Method::POST, &start, Some(body.clone()),),
        send(&second_router, Method::POST, &start, Some(body)),
    );
    let (first_status, first_body) = first?;
    let (second_status, second_body) = second?;
    assert_eq!(first_status, StatusCode::ACCEPTED, "{first_body}");
    assert_eq!(second_status, StatusCode::ACCEPTED, "{second_body}");
    let first_replayed = first_body["prepared"]["replayed"].as_bool();
    let second_replayed = second_body["prepared"]["replayed"].as_bool();
    assert_eq!(
        [first_replayed, second_replayed]
            .into_iter()
            .filter(|replayed| *replayed == Some(true))
            .count(),
        1
    );
    assert_eq!(
        first_body["prepared"]["bindingId"],
        second_body["prepared"]["bindingId"]
    );
    let (bindings, pending): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM factory_run_bindings \
           WHERE org_id='local' AND factory_project_id=$1), \
                (SELECT count(*) FROM factory_pending_starts \
           WHERE org_id='local' AND factory_project_id=$1 AND kickoff_key=$2)",
    )
    .bind(PROJECT)
    .bind(KICKOFF)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!((bindings, pending), (1, 1));
    Ok(())
}
