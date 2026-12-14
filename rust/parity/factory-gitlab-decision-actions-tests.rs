use std::error::Error;
use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use factory_dispatcher::slots::SlotsLedger;
use mastra_contracts::factory_dispatch_policy::DispatchLimits;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::Service;

use super::{DispatchRuntime, Original, ProjectReads, SandboxEnvKey};

const PROJECT_A: &str = "d0000000-0000-4000-8000-000000000001";
const PROJECT_B: &str = "d0000000-0000-4000-8000-000000000002";
const PROJECT_FOREIGN: &str = "d0000000-0000-4000-8000-000000000003";
const ITEM_A: &str = "d1000000-0000-4000-8000-000000000001";
const ITEM_B: &str = "d1000000-0000-4000-8000-000000000002";
const ITEM_FOREIGN: &str = "d1000000-0000-4000-8000-000000000003";
const SESSION_A: &str = "gitlab-sidecar-session-a";
const SESSION_THREAD_A: &str = "gitlab-sidecar-thread-a";
const REPOSITORY_CONNECTION_A: &str = "d3000000-0000-4000-8000-000000000001";
const REPOSITORY_LINK_A: &str = "d3000000-0000-4000-8000-000000000002";
const DECISION_APPROVE: &str = "d2000000-0000-4000-8000-000000000001";
const DECISION_DISMISS: &str = "d2000000-0000-4000-8000-000000000002";
const DECISION_RETRY: &str = "d2000000-0000-4000-8000-000000000003";
const DECISION_FOREIGN_TENANT: &str = "d2000000-0000-4000-8000-000000000004";
const DECISION_OTHER_PROJECT: &str = "d2000000-0000-4000-8000-000000000005";

fn project_reads(pool: PgPool) -> ProjectReads {
    let sandbox_env_key =
        SandboxEnvKey::from_config("AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQE=")
            .expect("fixed test key is valid");
    let integrations_readiness =
        super::IntegrationReadiness::new(pool.clone(), sandbox_env_key.clone());
    ProjectReads {
        pool,
        sessions: Arc::new(dev::session_runtime::test_registry()),
        split_window: super::factory_metrics_storage::SplitWindow::default(),
        integrations: &["github"],
        session_repository_registered: false,
        version_control_configured: false,
        native_features: false,
        mcp_configuration: None,
        github_configured: false,
        cold_run_queue: false,
        sandbox_env_key,
        local_factory_settings: false,
        cold_model_catalog: false,
        catalog_state: crate::catalog_environment::CatalogState::Unavailable,
        provider_check_client: Default::default(),
        gitlab: None,
        github_webhook_secret: String::new(),
        github_app: None,
        github_token: None,
        gitlab_webhook_secret: String::new(),
        integrations_readiness,
        run_slots: SlotsLedger::new(),
        dispatch_limits: DispatchLimits::new(Some(8.0), Some(2.0)),
    }
}

async fn seed_project(pool: &PgPool, org: &str, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_projects (id,org_id,created_by,name,created_at,updated_at) \
         VALUES ($1::uuid,$2,'test','sidecar actions',now(),now())",
    )
    .bind(id)
    .bind(org)
    .execute(pool)
    .await?;
    super::factory_intake_registry::seed_new_project(pool, org, id)
        .await
        .map_err(|error| sqlx::Error::Protocol(error.to_string()))
}

async fn seed_item(pool: &PgPool, org: &str, project: &str, item: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO factory_work_items (id,org_id,factory_project_id,title,created_at,updated_at) \
         VALUES ($1::uuid,$2,$3,'sidecar work',now(),now())",
    )
    .bind(item)
    .bind(org)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_board_items \
         (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,sessions,revision,created_by,created_at,updated_at) \
         VALUES ($1::uuid,$2,$3,$4,'work','[]','[]','{}',7,'test',now(),now())",
    )
    .bind(item)
    .bind(org)
    .bind(project)
    .bind(item)
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_factory_session(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE factory_board_items SET stages='[\"planning\"]', sessions=$2 \
         WHERE id=$1::uuid",
    )
    .bind(ITEM_A)
    .bind(json!({"work":{"sessionId":SESSION_A,"threadId":SESSION_THREAD_A}}))
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_source_control_connections \
         (id,factory_project_id,integration_id,installation_id,created_by_user_id,created_at) \
         VALUES ($1::uuid,$2,'github','sidecar-installation','local',now())",
    )
    .bind(REPOSITORY_CONNECTION_A)
    .bind(PROJECT_A)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_project_repositories \
         (id,connection_id,repository_id,branch,position,in_environment,last_build_status,created_at,updated_at) \
         VALUES ($1::uuid,$2,'sidecar-repository','main',0,true,'configured',now(),now())",
    )
    .bind(REPOSITORY_LINK_A)
    .bind(REPOSITORY_CONNECTION_A)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO source_control_sessions \
         (id,session_id,project_repository_id,factory_project_id,org_id,user_id,branch,base_branch,title,visibility, \
          resources_migrated_at,visibility_checked_at,created_at,updated_at) \
         VALUES ('d4000000-0000-4000-8000-000000000001',$1,$2,$3,'local',$4,'factory/sidecar','main', \
          'Sidecar run','org',now(),now(),now(),now())",
    )
    .bind(SESSION_A)
    .bind(REPOSITORY_LINK_A)
    .bind(PROJECT_A)
    .bind(format!("factory-project:{PROJECT_A}"))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_sidecar(
    pool: &PgPool,
    id: &str,
    org: &str,
    project: &str,
    item: &str,
    status: &str,
) -> Result<(), sqlx::Error> {
    let evaluation = format!("evaluation-{id}");
    let idempotency_key = format!("gitlab:99:{id}");
    let decision = json!({
        "type":"sendMessage",
        "role":"work",
        "idempotencyKey":idempotency_key,
        "message":"Review the merged change."
    });
    let failed = status == "failed";
    sqlx::query(
        "INSERT INTO factory_deferred_decisions \
         (id,org_id,factory_project_id,evaluation_id,work_item_id,idempotency_key,causal_chain,actor,decision,status,attempts,available_at,completed_at,last_error,failure_code,failure_occurrence,created_at,updated_at) \
         VALUES ($1::uuid,$2,$3,$4,$5,$6,'[]',$7,$8,'succeeded',1,now(),now(),NULL,NULL,0,now(),now())",
    )
    .bind(id)
    .bind(org)
    .bind(project)
    .bind(&evaluation)
    .bind(item)
    .bind(&idempotency_key)
    .bind(json!({"type":"gitlab","trusted":true,"factoryAuthored":false}))
    .bind(&decision)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO factory_gitlab_authoring_retries \
         (decision_id,org_id,factory_project_id,evaluation_id,work_item_id,idempotency_key,decision,tracking_revision,status,attempts,available_at,created_at,updated_at,completed_at,failure_code,last_error,failure_occurrence) \
         VALUES ($1::uuid,$2,$3,$4,$5,$6,$7,7,$8,$9,now(),now(),now(),$10,$11,$12,$13)",
    )
    .bind(id)
    .bind(org)
    .bind(project)
    .bind(evaluation)
    .bind(item)
    .bind(idempotency_key)
    .bind(decision)
    .bind(status)
    .bind(i32::from(failed))
    .bind(if failed { Some(chrono::Utc::now()) } else { None })
    .bind(if failed { Some("run_failed") } else { None })
    .bind(if failed { Some("previous worker failed") } else { None })
    .bind(i32::from(failed))
    .execute(pool)
    .await?;
    Ok(())
}

async fn request(
    app: &mut axum::Router,
    method: &str,
    uri: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header("host", "127.0.0.1:3000")
        .body(Body::empty())?;
    let response = app.call(request).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await?;
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body)?
    };
    Ok((status, body))
}

#[tokio::test]
async fn public_gitlab_sidecar_actions_project_and_tenant_scope_and_update_projection()
-> Result<(), Box<dyn Error>> {
    let database = replay_db_rs::ReplayDb::start(replay_db_rs::ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&database.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    seed_project(&pool, "local", PROJECT_A).await?;
    seed_project(&pool, "local", PROJECT_B).await?;
    seed_project(&pool, "other-tenant", PROJECT_FOREIGN).await?;
    seed_item(&pool, "local", PROJECT_A, ITEM_A).await?;
    seed_item(&pool, "local", PROJECT_B, ITEM_B).await?;
    seed_item(&pool, "other-tenant", PROJECT_FOREIGN, ITEM_FOREIGN).await?;
    seed_factory_session(&pool).await?;
    seed_sidecar(
        &pool,
        DECISION_APPROVE,
        "local",
        PROJECT_A,
        ITEM_A,
        "proposed",
    )
    .await?;
    seed_sidecar(
        &pool,
        DECISION_DISMISS,
        "local",
        PROJECT_A,
        ITEM_A,
        "proposed",
    )
    .await?;
    seed_sidecar(&pool, DECISION_RETRY, "local", PROJECT_A, ITEM_A, "failed").await?;
    seed_sidecar(
        &pool,
        DECISION_FOREIGN_TENANT,
        "other-tenant",
        PROJECT_FOREIGN,
        ITEM_FOREIGN,
        "proposed",
    )
    .await?;
    seed_sidecar(
        &pool,
        DECISION_OTHER_PROJECT,
        "local",
        PROJECT_B,
        ITEM_B,
        "proposed",
    )
    .await?;

    let (_shutdown, shutdown_rx) = tokio::sync::watch::channel(false);
    let runtime = DispatchRuntime::new(pool.clone(), shutdown_rx);
    let mut app = super::factory_router::router(
        project_reads(pool.clone()),
        Arc::new(super::factory_feed_events::Feed::default()),
        Arc::new(tokio::sync::Notify::new()),
        Original::Disabled,
        runtime,
    );

    for (id, project, expected_status) in [
        (
            DECISION_FOREIGN_TENANT,
            PROJECT_FOREIGN,
            StatusCode::NOT_FOUND,
        ),
        (DECISION_OTHER_PROJECT, PROJECT_A, StatusCode::CONFLICT),
    ] {
        let (status, body) = request(
            &mut app,
            "POST",
            &format!("/web/factory/projects/{project}/decisions/{id}/approve"),
        )
        .await?;
        assert_eq!(status, expected_status, "{body}");
        let stored: String = sqlx::query_scalar(
            "SELECT status FROM factory_gitlab_authoring_retries WHERE decision_id=$1::uuid",
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, "proposed");
    }

    let (status, attention) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/attention?view=open"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{attention}");
    assert_eq!(attention["kinds"]["automation-proposed"]["open"], 2);
    assert_eq!(attention["kinds"]["automation-failed"]["open"], 1);
    let attention_items = attention["items"]
        .as_array()
        .ok_or("attention items absent")?;
    assert_eq!(attention_items.len(), 3);
    assert!(!attention_items.iter().any(|item| {
        item["key"]
            == format!(
                "factory:{PROJECT_A}:attention:automation-proposed:{DECISION_FOREIGN_TENANT}:0"
            )
    }));
    assert!(!attention_items.iter().any(|item| {
        item["key"]
            == format!(
                "factory:{PROJECT_A}:attention:automation-proposed:{DECISION_OTHER_PROJECT}:0"
            )
    }));

    let (status, receipt) = request(
        &mut app,
        "POST",
        &format!(
            "/web/factory/projects/{PROJECT_A}/attention/automation-proposed/{DECISION_APPROVE}/0/read"
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{receipt}");
    assert_eq!(receipt["receipt"]["state"], "read");

    let (status, archived_receipt) = request(
        &mut app,
        "POST",
        &format!(
            "/web/factory/projects/{PROJECT_A}/attention/automation-proposed/{DECISION_APPROVE}/0/archive"
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{archived_receipt}");
    assert_eq!(archived_receipt["receipt"]["state"], "archived");
    let (status, archived_attention) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/attention?view=archived"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{archived_attention}");
    assert_eq!(
        archived_attention["items"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(archived_attention["items"][0]["archived"], true);

    let (status, restored_receipt) = request(
        &mut app,
        "POST",
        &format!(
            "/web/factory/projects/{PROJECT_A}/attention/automation-proposed/{DECISION_APPROVE}/0/restore"
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{restored_receipt}");
    assert_eq!(restored_receipt["receipt"]["state"], "read");

    let (status, unread_attention) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/attention?view=unread"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unread_attention}");
    assert_eq!(
        unread_attention["kinds"]["automation-proposed"]["unread"],
        1
    );
    assert_eq!(unread_attention["kinds"]["automation-failed"]["unread"], 1);
    assert_eq!(unread_attention["items"].as_array().map(Vec::len), Some(2));

    let (status, read_all) = request(
        &mut app,
        "POST",
        &format!("/web/factory/projects/{PROJECT_A}/attention/read-all"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{read_all}");
    assert_eq!(read_all["ok"], true);
    let (status, all_read) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/attention?view=unread"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{all_read}");
    assert_eq!(all_read["kinds"]["automation-proposed"]["unread"], 0);
    assert_eq!(all_read["kinds"]["automation-failed"]["unread"], 0);
    assert_eq!(all_read["items"].as_array().map(Vec::len), Some(0));

    let (status, foreign_attention) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_FOREIGN}/attention?view=open"),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_attention}");

    let (status, other_attention) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_B}/attention?view=open"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other_attention}");
    let other_attention_items = other_attention["items"]
        .as_array()
        .ok_or("attention items absent")?;
    assert_eq!(other_attention_items.len(), 1);
    assert_eq!(
        other_attention_items[0]["key"],
        format!("factory:{PROJECT_B}:attention:automation-proposed:{DECISION_OTHER_PROJECT}:0"),
        "{other_attention}"
    );

    let (status, session_rows) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/session-rows?sort=activity"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{session_rows}");
    let rows: Vec<&Value> = session_rows["groups"]
        .as_array()
        .ok_or("session row groups absent")?
        .iter()
        .flat_map(|group| group["rows"].as_array().into_iter().flatten())
        .collect();
    let session_row = rows
        .into_iter()
        .find(|row| row["session"]["sessionId"] == SESSION_A)
        .ok_or("factory session row missing")?;
    assert_eq!(session_row["status"], "waiting");
    assert_eq!(session_row["itemId"], ITEM_A);
    assert_eq!(session_row["threadId"], SESSION_THREAD_A);

    let (status, session_activity) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/session-activity"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{session_activity}");
    assert_eq!(session_activity["cardStatuses"][ITEM_A], "waiting");
    assert_eq!(session_activity["cards"]["waiting"], 1);

    let (status, starters) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/work-items/starters"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{starters}");
    assert_eq!(starters["failed"], 1, "{starters}");

    for (id, action, expected_status) in [
        (DECISION_APPROVE, "approve", "pending"),
        (DECISION_DISMISS, "dismiss", "dismissed"),
        (DECISION_RETRY, "retry", "retry"),
    ] {
        let (status, body) = request(
            &mut app,
            "POST",
            &format!("/web/factory/projects/{PROJECT_A}/decisions/{id}/{action}"),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["decision"]["id"], id);
        assert_eq!(body["decision"]["status"], expected_status);
        let stored: String = sqlx::query_scalar(
            "SELECT status FROM factory_gitlab_authoring_retries WHERE decision_id=$1::uuid",
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stored, expected_status);
    }

    let (status, projection) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/decisions"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{projection}");
    let rows = projection["decisions"]
        .as_array()
        .ok_or("decisions array absent")?;
    for (id, expected_status) in [
        (DECISION_APPROVE, "pending"),
        (DECISION_DISMISS, "dismissed"),
        (DECISION_RETRY, "retry"),
    ] {
        let row = rows
            .iter()
            .find(|row| row["id"] == id)
            .ok_or("local sidecar decision missing from projection")?;
        assert_eq!(row["status"], expected_status);
    }
    assert!(!rows.iter().any(|row| row["id"] == DECISION_FOREIGN_TENANT));

    let (status, cleared_attention) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/attention?view=open"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{cleared_attention}");
    assert_eq!(cleared_attention["kinds"]["automation-proposed"]["open"], 0);
    assert_eq!(cleared_attention["kinds"]["automation-failed"]["open"], 0);
    assert_eq!(cleared_attention["items"].as_array().map(Vec::len), Some(0));

    let (status, queue) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_A}/run-queue"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{queue}");
    assert_eq!(queue["queuedCount"], 2);
    let queued = queue["queued"].as_array().ok_or("queued array absent")?;
    for id in [DECISION_APPROVE, DECISION_RETRY] {
        let row = queued
            .iter()
            .find(|row| row["decisionId"] == id)
            .ok_or("pending sidecar decision missing from run queue")?;
        assert_eq!(row["state"], "waiting");
        assert_eq!(row["lane"], "automated");
        assert_eq!(row["workItem"]["id"], ITEM_A);
    }
    assert!(
        !queued
            .iter()
            .any(|row| row["decisionId"] == DECISION_DISMISS)
    );

    let (status, foreign_queue) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_FOREIGN}/run-queue"),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_queue}");

    let (status, other_queue) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_B}/run-queue"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other_queue}");
    assert_eq!(other_queue["queuedCount"], 0);
    assert_eq!(other_queue["queued"].as_array().map(Vec::len), Some(0));

    let (status, other_projection) = request(
        &mut app,
        "GET",
        &format!("/web/factory/projects/{PROJECT_B}/decisions"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other_projection}");
    let other_rows = other_projection["decisions"]
        .as_array()
        .ok_or("decisions array absent")?;
    assert_eq!(other_rows.len(), 1);
    assert_eq!(other_rows[0]["id"], DECISION_OTHER_PROJECT);
    assert_eq!(other_rows[0]["status"], "proposed");
    Ok(())
}
