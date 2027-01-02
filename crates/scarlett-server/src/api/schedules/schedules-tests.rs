use super::*;
use axum::{
    Router,
    body::{Body, to_bytes},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::Value;
use sqlx::Connection;
use std::time::Duration;
use tokio::time::timeout;
use tower::ServiceExt;

pub(super) const PROJECT: &str = "11111111-1111-1111-1111-111111111111";

pub(super) async fn mounted_router() -> Result<(ReplayDb, Router), Box<dyn std::error::Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name) VALUES ($1::uuid, 'local', 'local', $1) ON CONFLICT (id) DO NOTHING",
    )
    .bind(PROJECT)
    .execute(&storage.pool)
    .await?;
    let router = crate::units::test_app(storage);
    Ok((db, router))
}
pub(super) async fn request(
    router: &Router,
    method: axum::http::Method,
    path: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = axum::http::Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-scarlett-project", PROJECT);
    if body.is_some() {
        builder = builder.header("content-type", "application/json");
    }
    let request =
        builder.body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 65_536).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn legacy_routes_cannot_access_project_owned_schedules() -> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    seed_schedule(&pool, "foreign-scoped", processor_target(json!({}))).await?;
    sqlx::query("UPDATE public.scarlett_schedules SET org_id = 'foreign', project_id = $1 WHERE id = 'foreign-scoped'")
        .bind(uuid::Uuid::parse_str("22222222-2222-2222-2222-222222222222")?)
        .execute(&pool).await?;
    let (status, list) = request(&router, Method::GET, "/api/schedules", None).await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["schedules"], json!([]));
    for (method, path, body) in [
        (Method::GET, "/api/schedules/foreign-scoped", None),
        (Method::GET, "/api/schedules/foreign-scoped/triggers", None),
        (Method::PATCH, "/api/schedules/foreign-scoped", Some(json!({"metadata":{"changed":true}}))),
        (Method::POST, "/api/schedules/foreign-scoped/pause", None),
        (Method::POST, "/api/schedules/foreign-scoped/resume", None),
        (Method::POST, "/api/schedules/foreign-scoped/run", None),
        (Method::DELETE, "/api/schedules/foreign-scoped", None),
    ] {
        let (status, response) = request(&router, method, path, body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {response}");
    }
    let (status, metadata): (String, Option<sqlx::types::Json<Value>>) = sqlx::query_as(
        "SELECT status, metadata FROM public.scarlett_schedules WHERE id = 'foreign-scoped'",
    ).fetch_one(&pool).await?;
    assert_eq!(status, "active");
    assert!(metadata.is_none());
    Ok(())
}

#[tokio::test]
async fn schedule_creation_rejects_foreign_and_missing_agents() -> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    let foreign = uuid::Uuid::parse_str("22222222-2222-2222-2222-222222222222")?;
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name) VALUES ($1, 'local', 'local', 'foreign')")
        .bind(foreign).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO public.scarlett_agents (id, status, "authorId", visibility, "createdAt", "updatedAt", org_id, project_id) VALUES ('scope-check-agent', 'published', 'local', 'private', now(), now(), 'local', $1)"#)
        .bind(foreign).execute(&pool).await?;
    let run_at = chrono::Utc::now().timestamp_millis() + 60_000;
    for agent in ["scope-check-agent", "absent-agent"] {
        let (status, body) = request(&router, axum::http::Method::POST, "/api/schedules", Some(json!({
            "id":"scope-check", "agentId":agent, "prompt":"hello", "runAt":run_at
        }))).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
    let (status, body) = request(&router, axum::http::Method::GET, "/api/schedules", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["schedules"], json!([]));
    Ok(())
}

#[tokio::test]
async fn schedule_lifecycle_is_durable_and_scoped_to_existing_records()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    db.apply(r#"
        INSERT INTO "scarlett_schedules" (
            id, target, cron, timezone, status, next_fire_at, last_fire_at, last_run_id,
            created_at, updated_at, metadata, owner_type, owner_id, run_at, end_at
        ) VALUES (
            'lifecycle-fixture', '{"type":"workflow","workflowId":"code-agent-input-processor","inputData":{"before":true}}',
            '0 0 1 JAN *', 'UTC', 'active', 4102444800000, NULL, NULL,
            1700000000000, 1700000000000, '{"source":"synthetic"}', NULL, NULL, NULL, NULL
        );
        INSERT INTO "scarlett_schedule_triggers" (
            id, schedule_id, run_id, scheduled_fire_at, actual_fire_at, outcome,
            error, trigger_kind, parent_trigger_id, metadata
        ) VALUES (
            'lifecycle-trigger', 'lifecycle-fixture', 'synthetic-run', 1700000000000,
            1700000000100, 'succeeded', NULL, 'manual', NULL, '{"fixture":true}'
        );
    "#).await?;

    let (status, paused) = request(
        &router,
        axum::http::Method::POST,
        "/api/schedules/lifecycle-fixture/pause",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["status"], "paused");
    let (status, read) = request(
        &router,
        axum::http::Method::GET,
        "/api/schedules/lifecycle-fixture",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["status"], "paused");

    let (status, resumed) = request(
        &router,
        axum::http::Method::POST,
        "/api/schedules/lifecycle-fixture/resume",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["status"], "active");
    let (status, read) = request(
        &router,
        axum::http::Method::GET,
        "/api/schedules/lifecycle-fixture",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["status"], "active");

    let (status, updated) = request(
        &router,
        axum::http::Method::PATCH,
        "/api/schedules/lifecycle-fixture",
        Some(json!({"metadata":{"source":"updated"},"inputData":{"after":true,"phase":"input","messages":[]}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["metadata"], serde_json::json!({"source":"updated"}));
    assert_eq!(
        updated["inputData"],
        serde_json::json!({"after":true,"phase":"input","messages":[]})
    );
    let (status, read) = request(
        &router,
        axum::http::Method::GET,
        "/api/schedules/lifecycle-fixture",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read["metadata"], serde_json::json!({"source":"updated"}));
    assert_eq!(
        read["inputData"],
        serde_json::json!({"after":true,"phase":"input","messages":[]})
    );

    let (status, triggers) = request(
        &router,
        axum::http::Method::GET,
        "/api/schedules/lifecycle-fixture/triggers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{triggers}");
    assert_eq!(triggers["triggers"][0]["runId"], "synthetic-run");
    let (status, run) = request(
        &router,
        Method::POST,
        "/api/schedules/lifecycle-fixture/run",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["scheduleId"], "lifecycle-fixture");
    let (status, triggers) = request(
        &router,
        Method::GET,
        "/api/schedules/lifecycle-fixture/triggers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{triggers}");
    let new = &triggers["triggers"][0];
    assert_eq!(new["runId"], run["claimId"]);
    assert_eq!(new["scheduledFireAt"], run["scheduledFireAt"]);
    assert_eq!(new["triggerKind"], "manual");
    assert_eq!(new["outcome"], "succeeded");
    let claim = run["claimId"].as_str().ok_or("manual claim missing")?;
    let (status, detail) = request(
        &router,
        Method::GET,
        &format!("/api/workflows/code-agent-input-processor/runs/{claim}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "success");
    assert_eq!(
        detail["payload"],
        json!({"after":true,"phase":"input","messages":[]})
    );
    assert_eq!(detail["steps"]["processor:task-state"]["status"], "success");
    assert!(detail["steps"].get("scheduleTrigger").is_none());
    assert_eq!(
        detail["result"]["systemMessages"],
        json!([{"role":"system","content":crate::units::scarlett_task_state::INPUT_NOTICE}])
    );
    let (run_status, header, last_seq): (String, Value, i32) = sqlx::query_as(
        r#"SELECT status, header, "lastSeq" FROM public.scarlett_workflow_runs
           WHERE workflow_name = 'code-agent-input-processor' AND run_id = $1"#,
    )
    .bind(claim)
    .fetch_one(&pool)
    .await?;
    assert_eq!(run_status, "success");
    assert_eq!(header["status"], "success");
    assert_eq!(header["result"], detail["result"]);
    assert_eq!(
        header["scheduleTrigger"],
        json!({
            "scheduleId":"lifecycle-fixture",
            "scheduledFireAt":run["scheduledFireAt"],
            "triggerKind":"manual"
        })
    );
    let journal: Vec<(String, Option<String>, Option<Value>)> = sqlx::query_as(
        r#"SELECT kind, step_id, payload FROM public.scarlett_workflow_run_entries
           WHERE workflow_name = 'code-agent-input-processor' AND run_id = $1 ORDER BY seq"#,
    )
    .bind(claim)
    .fetch_all(&pool)
    .await?;
    assert_eq!(i32::try_from(journal.len())?, last_seq);
    assert!(journal.iter().any(|(kind, step, payload)| {
        kind == "step"
            && step.as_deref() == Some("input")
            && payload.as_ref().is_some_and(|payload| {
                payload == &json!({"after":true,"phase":"input","messages":[]})
            })
    }));
    assert!(journal.iter().any(|(kind, step, payload)| {
        kind == "step"
            && step.as_deref() == Some("processor:task-state")
            && payload
                .as_ref()
                .is_some_and(|payload| payload["status"] == "success")
    }));
    assert!(journal.iter().any(|(kind, _, payload)| {
        kind == "state" && payload.as_ref().is_some_and(Value::is_object)
    }));
    assert_eq!(triggers["triggers"][1]["runId"], "synthetic-run");
    let (status, after_run) = request(
        &router,
        Method::GET,
        "/api/schedules/lifecycle-fixture",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_run}");
    assert_eq!(after_run["nextFireAt"], read["nextFireAt"]);

    let (status, missing) = request(
        &router,
        axum::http::Method::GET,
        "/api/schedules/missing-lifecycle-fixture",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    let (status, wrong_pause) = request(
        &router,
        axum::http::Method::POST,
        "/api/schedules/missing-lifecycle-fixture/pause",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{wrong_pause}");
    let (status, wrong_resume) = request(
        &router,
        axum::http::Method::POST,
        "/api/schedules/missing-lifecycle-fixture/resume",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{wrong_resume}");
    let (status, wrong_update) = request(
        &router,
        axum::http::Method::PATCH,
        "/api/schedules/missing-lifecycle-fixture",
        Some(serde_json::json!({"metadata":{"unexpected":true}})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{wrong_update}");
    let (status, wrong_delete) = request(
        &router,
        axum::http::Method::DELETE,
        "/api/schedules/missing-lifecycle-fixture",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{wrong_delete}");
    let (status, still_present) = request(
        &router,
        axum::http::Method::GET,
        "/api/schedules/lifecycle-fixture",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{still_present}");
    assert_eq!(still_present["id"], "lifecycle-fixture");

    let (status, deleted) = request(
        &router,
        axum::http::Method::DELETE,
        "/api/schedules/lifecycle-fixture",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["message"], "Schedule deleted");
    let (status, deleted_read) = request(
        &router,
        axum::http::Method::GET,
        "/api/schedules/lifecycle-fixture",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{deleted_read}");
    let (status, deleted_triggers) = request(
        &router,
        axum::http::Method::GET,
        "/api/schedules/lifecycle-fixture/triggers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{deleted_triggers}");
    assert_eq!(deleted_triggers["error"], "Schedule not found");
    Ok(())
}

async fn seed_schedule(pool: &sqlx::PgPool, id: &str, target: Value) -> sqlx::Result<()> {
    sqlx::query(
        r#"INSERT INTO public.scarlett_schedules
           (id, target, cron, timezone, status, next_fire_at, created_at, updated_at)
           VALUES ($1, $2, '0 0 1 JAN *', 'UTC', 'active', 4102444800000, 1700000000000, 1700000000000)"#,
    )
    .bind(id)
    .bind(target)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn trigger_list_requires_an_existing_visible_schedule()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    ensure_schedule_storage(&pool).await?;
    seed_schedule(&pool, "visible-empty-schedule", processor_target(json!({}))).await?;
    seed_schedule(
        &pool,
        "hidden-native-schedule",
        json!({
            "type": "agent",
            "agentId": "private-agent",
            "nativeScheduleCaller": {"userId": "another-user", "orgId": "another-org"}
        }),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_schedule_triggers
           (id, schedule_id, run_id, scheduled_fire_at, actual_fire_at, outcome, trigger_kind)
           VALUES ('hidden-native-trigger', 'hidden-native-schedule', NULL, 1700000000000, 1700000000100, 'succeeded', 'manual')"#,
    )
    .execute(&pool)
    .await?;

    let (status, empty) = request(
        &router,
        Method::GET,
        "/api/schedules/visible-empty-schedule/triggers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["triggers"], json!([]));

    let (status, missing) = request(
        &router,
        Method::GET,
        "/api/schedules/missing-trigger-schedule/triggers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing, json!({"error": "Schedule not found"}));

    for path in [
        "/api/schedules/hidden-native-schedule/triggers",
        "/api/schedules/hidden-native-schedule/triggers?limit=invalid",
    ] {
        let (status, body) = request(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {body}");
        assert_eq!(body, json!({"error": "Schedule not found"}));
    }
    Ok(())
}

fn processor_target(input: Value) -> Value {
    json!({"type":"workflow","workflowId":"code-agent-input-processor","inputData":input})
}

#[tokio::test]
async fn concurrent_manual_claims_each_record_exactly_one_trigger()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::ensure_schedule_storage(&pool).await?;
    let (status, listed) = request(&router, Method::GET, "/api/schedules", None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    seed_schedule(
        &pool,
        "concurrent-fixture",
        processor_target(json!({"phase":"input","messages":[]})),
    )
    .await?;

    let path = "/api/schedules/concurrent-fixture/run";
    let runs =
        futures_util::future::join_all((0..8).map(|_| request(&router, Method::POST, path, None)))
            .await;
    let mut claims = std::collections::HashSet::new();
    for run in runs {
        let (status, body) = run?;
        assert_eq!(status, StatusCode::OK, "{body}");
        claims.insert(
            body["claimId"]
                .as_str()
                .ok_or("manual claim missing")?
                .to_owned(),
        );
    }
    assert_eq!(claims.len(), 8);

    let (status, triggers) = request(
        &router,
        Method::GET,
        "/api/schedules/concurrent-fixture/triggers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{triggers}");
    let rows = triggers["triggers"].as_array().ok_or("triggers missing")?;
    let trigger_runs: std::collections::HashSet<&str> = rows
        .iter()
        .filter_map(|row| row["runId"].as_str())
        .collect();
    assert_eq!(rows.len(), 8);
    assert_eq!(
        trigger_runs,
        claims
            .iter()
            .map(String::as_str)
            .collect::<std::collections::HashSet<_>>()
    );
    assert!(
        rows.iter()
            .all(|row| row["outcome"] == "succeeded" && row["triggerKind"] == "manual")
    );

    let saved: (i64, i64) = sqlx::query_as(
        r#"SELECT count(*), count(*) FILTER (WHERE status = 'success')
           FROM public.scarlett_workflow_runs
           WHERE workflow_name = 'code-agent-input-processor' AND run_id = ANY($1)"#,
    )
    .bind(claims.iter().cloned().collect::<Vec<_>>())
    .fetch_one(&pool)
    .await?;
    assert_eq!(saved, (8, 8));
    let claim_ids: Vec<String> = claims.iter().cloned().collect();
    let journal_entries: Vec<(String, i64, i64, i64, i64)> = sqlx::query_as(
        r#"SELECT run_id, count(*), count(*) FILTER (WHERE kind = 'state'),
                  count(*) FILTER (WHERE kind = 'step' AND step_id = 'input'),
                  count(*) FILTER (WHERE kind = 'step' AND step_id = 'processor:task-state')
           FROM public.scarlett_workflow_run_entries
           WHERE workflow_name = 'code-agent-input-processor' AND run_id = ANY($1)
           GROUP BY run_id ORDER BY run_id"#,
    )
    .bind(&claim_ids)
    .fetch_all(&pool)
    .await?;
    assert_eq!(journal_entries.len(), 8);
    assert!(
        journal_entries
            .iter()
            .all(|(run_id, count, states, inputs, processor)| {
                claims.contains(run_id) && (*count, *states, *inputs, *processor) == (11, 1, 1, 1)
            })
    );
    let headers: Vec<(String, Value)> = sqlx::query_as(
        r#"SELECT run_id, header FROM public.scarlett_workflow_runs
           WHERE workflow_name = 'code-agent-input-processor' AND run_id = ANY($1)
           ORDER BY run_id"#,
    )
    .bind(&claim_ids)
    .fetch_all(&pool)
    .await?;
    assert_eq!(headers.len(), 8);
    assert!(headers.iter().all(|(run_id, header)| {
        claims.contains(run_id)
            && header["scheduleTrigger"]["scheduleId"] == "concurrent-fixture"
            && header["scheduleTrigger"]["triggerKind"] == "manual"
    }));
    Ok(())
}

#[tokio::test]
async fn invalid_processor_and_unknown_workflow_fail_distinguishably_without_fake_runs()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::ensure_schedule_storage(&pool).await?;
    let (status, listed) = request(&router, Method::GET, "/api/schedules", None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    seed_schedule(
        &pool,
        "invalid-processor-fixture",
        processor_target(json!({"phase":"input"})),
    )
    .await?;
    seed_schedule(
        &pool,
        "unknown-workflow-fixture",
        json!({"type":"workflow","workflowId":"no-such-workflow","inputData":{"phase":"input","messages":[]}}),
    )
    .await?;

    let (status, invalid_run) = request(
        &router,
        Method::POST,
        "/api/schedules/invalid-processor-fixture/run",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{invalid_run}");
    let (status, unknown_run) = request(
        &router,
        Method::POST,
        "/api/schedules/unknown-workflow-fixture/run",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unknown_run}");

    let (status, invalid_triggers) = request(
        &router,
        Method::GET,
        "/api/schedules/invalid-processor-fixture/triggers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{invalid_triggers}");
    let invalid = &invalid_triggers["triggers"][0];
    assert_eq!(invalid["outcome"], "failed");
    assert_eq!(invalid["runId"], invalid_run["claimId"]);
    assert!(
        invalid["error"]
            .as_str()
            .is_some_and(|error| error.contains("requires messageList or messages")),
        "{invalid}"
    );
    let invalid_claim = invalid_run["claimId"]
        .as_str()
        .ok_or("manual claim missing")?;
    let (status, detail) = request(
        &router,
        Method::GET,
        &format!("/api/workflows/code-agent-input-processor/runs/{invalid_claim}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["status"], "failed");

    let (status, unknown_triggers) = request(
        &router,
        Method::GET,
        "/api/schedules/unknown-workflow-fixture/triggers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unknown_triggers}");
    let unknown = &unknown_triggers["triggers"][0];
    assert_eq!(unknown["outcome"], "failed");
    assert_eq!(unknown["runId"], Value::Null);
    assert_eq!(
        unknown["error"],
        "Workflow \"no-such-workflow\" has no native scheduled executor"
    );
    let unknown_claim = unknown_run["claimId"]
        .as_str()
        .ok_or("manual claim missing")?;
    let stored: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_runs WHERE run_id = $1")
            .bind(unknown_claim)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, 0);
    Ok(())
}

#[tokio::test]
async fn older_agent_manual_runs_are_rejected_without_persisting_triggers()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::ensure_schedule_storage(&pool).await?;
    let (status, listed) = request(&router, Method::GET, "/api/schedules", None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let cases = [
        (
            "agent-binding-fixture",
            json!({"type":"agent","agentId":"code-agent","prompt":"hi","threadId":"thread-1","resourceId":"user-1"}),
            "Scheduled agent execution requires a native controller session binding",
        ),
        (
            "agent-thread-only-fixture",
            json!({"type":"agent","agentId":"code-agent","prompt":"hi","threadId":"thread-1"}),
            "resourceId required when threadId is set",
        ),
    ];
    for (id, target, expected) in cases {
        seed_schedule(&pool, id, target).await?;
        let (status, run) = request(
            &router,
            Method::POST,
            &format!("/api/schedules/{id}/run"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{run}");
        assert_eq!(run["error"], expected);
        let (status, triggers) = request(
            &router,
            Method::GET,
            &format!("/api/schedules/{id}/triggers"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{triggers}");
        assert_eq!(triggers["triggers"], json!([]));
        let (status, schedule) =
            request(&router, Method::GET, &format!("/api/schedules/{id}"), None).await?;
        assert_eq!(status, StatusCode::OK, "{schedule}");
        assert_eq!(schedule["status"], "active");
        assert_eq!(schedule["nextFireAt"], 4102444800000i64);
        let persisted_triggers: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM public.scarlett_schedule_triggers WHERE schedule_id = $1",
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(persisted_triggers, 0);
    }
    let saved: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.scarlett_workflow_runs), (SELECT count(*) FROM public.scarlett_workflow_run_entries)",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(saved, (0, 0));
    Ok(())
}

#[tokio::test]
async fn trigger_insert_failure_rolls_back_the_saved_run_and_returns_500()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::ensure_schedule_storage(&pool).await?;
    let (status, listed) = request(&router, Method::GET, "/api/schedules", None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    seed_schedule(
        &pool,
        "rollback-fixture",
        processor_target(json!({"phase":"input","messages":[]})),
    )
    .await?;

    let (status, control) = request(
        &router,
        Method::POST,
        "/api/schedules/rollback-fixture/run",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{control}");

    db.apply(
        r#"ALTER TABLE public.scarlett_schedule_triggers
           ADD CONSTRAINT reject_succeeded_triggers CHECK (outcome <> 'succeeded') NOT VALID;"#,
    )
    .await?;
    let runs_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = 'code-agent-input-processor'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(runs_before, 1);
    let entries_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name = 'code-agent-input-processor'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(entries_before, 11);

    let (status, failed) = request(
        &router,
        Method::POST,
        "/api/schedules/rollback-fixture/run",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{failed}");
    assert_eq!(failed["error"], "Internal server error");

    let runs_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = 'code-agent-input-processor'",
    )
    .fetch_one(&pool)
    .await?;
    let entries_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name = 'code-agent-input-processor'",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(runs_after, runs_before);
    assert_eq!(entries_after, entries_before);
    let uncommitted_runs: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM public.scarlett_workflow_runs
           WHERE workflow_name = 'code-agent-input-processor' AND run_id <> $1"#,
    )
    .bind(control["claimId"].as_str().ok_or("control claim missing")?)
    .fetch_one(&pool)
    .await?;
    let uncommitted_entries: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM public.scarlett_workflow_run_entries
           WHERE workflow_name = 'code-agent-input-processor' AND run_id <> $1"#,
    )
    .bind(control["claimId"].as_str().ok_or("control claim missing")?)
    .fetch_one(&pool)
    .await?;
    assert_eq!((uncommitted_runs, uncommitted_entries), (0, 0));
    let (status, triggers) = request(
        &router,
        Method::GET,
        "/api/schedules/rollback-fixture/triggers",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{triggers}");
    assert_eq!(triggers["triggers"].as_array().map(Vec::len), Some(1));
    assert_eq!(triggers["triggers"][0]["runId"], control["claimId"]);
    let control_claim = control["claimId"].as_str().ok_or("control claim missing")?;
    let control_header: Value = sqlx::query_scalar(
        "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name = 'code-agent-input-processor' AND run_id = $1",
    )
    .bind(control_claim)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        control_header["scheduleTrigger"]["scheduleId"],
        "rollback-fixture"
    );
    let control_entries: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_run_entries WHERE workflow_name = 'code-agent-input-processor' AND run_id = $1",
    )
    .bind(control_claim)
    .fetch_one(&pool)
    .await?;
    assert_eq!(control_entries, entries_before);
    Ok(())
}

#[tokio::test]
async fn schedule_reads_bypass_ddl_while_a_connection_holds_row_locks()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::ensure_schedule_storage(&pool).await?;
    db.apply(
        r#"INSERT INTO "scarlett_schedules" (
            id, target, cron, timezone, status, next_fire_at, last_fire_at, last_run_id,
            created_at, updated_at, metadata, owner_type, owner_id, run_at, end_at
        ) VALUES (
            'locked-fixture', '{"type":"workflow","workflowId":"code-agent-input-processor","inputData":{"phase":"input","messages":[]}}',
            '0 0 1 JAN *', 'UTC', 'active', 4102444800000, NULL, NULL,
            1700000000000, 1700000000000, '{"source":"lock-regression"}', NULL, NULL, NULL, NULL
        );
        INSERT INTO "scarlett_schedule_triggers" (
            id, schedule_id, run_id, scheduled_fire_at, actual_fire_at, outcome,
            error, trigger_kind, parent_trigger_id, metadata
        ) VALUES (
            'locked-trigger', 'locked-fixture', 'locked-run', 1700000000000,
            1700000000100, 'succeeded', NULL, 'schedule-fire', NULL, '{"fixture":true}'
        );"#,
    )
    .await?;

    let mut lock_conn = pool.acquire().await?;
    let mut lock_txn = lock_conn.begin().await?;
    sqlx::query("SELECT id FROM scarlett_schedules WHERE id = 'locked-fixture' FOR UPDATE")
        .execute(&mut *lock_txn)
        .await?;

    let (status, listed) = timeout(
        Duration::from_secs(5),
        request(&router, Method::GET, "/api/schedules", None),
    )
    .await??;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let schedules = listed["schedules"].as_array().ok_or("schedules missing")?;
    assert_eq!(schedules.len(), 1);
    assert_eq!(schedules[0]["id"], "locked-fixture");
    assert_eq!(schedules[0]["status"], "active");
    assert_eq!(schedules[0]["nextFireAt"], 4102444800000i64);
    assert_eq!(schedules[0]["workflowId"], "code-agent-input-processor");
    assert_eq!(schedules[0]["metadata"]["source"], "lock-regression");

    let (status, detail) = timeout(
        Duration::from_secs(5),
        request(&router, Method::GET, "/api/schedules/locked-fixture", None),
    )
    .await??;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["id"], "locked-fixture");
    assert_eq!(detail["status"], "active");
    assert_eq!(detail["nextFireAt"], 4102444800000i64);
    assert_eq!(detail["metadata"]["source"], "lock-regression");

    let (status, triggers) = timeout(
        Duration::from_secs(5),
        request(
            &router,
            Method::GET,
            "/api/schedules/locked-fixture/triggers",
            None,
        ),
    )
    .await??;
    assert_eq!(status, StatusCode::OK, "{triggers}");
    let rows = triggers["triggers"].as_array().ok_or("triggers missing")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], "locked-trigger");
    assert_eq!(rows[0]["runId"], "locked-run");
    assert_eq!(rows[0]["outcome"], "succeeded");
    assert_eq!(rows[0]["triggerKind"], "schedule-fire");

    lock_txn.commit().await?;

    db.apply("DROP TABLE \"scarlett_schedule_triggers\"; DROP TABLE \"scarlett_schedules\";")
        .await?;
    let (status, missing_list) = timeout(
        Duration::from_secs(5),
        request(&router, Method::GET, "/api/schedules", None),
    )
    .await??;
    assert_eq!(
        (status, missing_list),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Internal server error"})
        )
    );
    let (status, missing_detail) = timeout(
        Duration::from_secs(5),
        request(&router, Method::GET, "/api/schedules/locked-fixture", None),
    )
    .await??;
    assert_eq!(
        (status, missing_detail),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": "Internal server error"})
        )
    );
    Ok(())
}
