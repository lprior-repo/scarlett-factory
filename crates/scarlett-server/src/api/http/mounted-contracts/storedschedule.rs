use super::*;

#[tokio::test]
async fn migrated_schedules_keep_history_and_project_boundaries() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    seed_legacy_schedules(&fx).await?;
    let mut tx = fx.pool.begin().await?;
    for migration in [
        include_str!("../../../../../../migrations/0561-schedule-ownership.sql"),
        include_str!("../../../../../../migrations/0564-schedule-user-owner.sql"),
        include_str!("../../../../../../migrations/0571-schedule-trigger-lifecycle.sql"),
    ] {
        sqlx::raw_sql(migration).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    let (status, owned) = send(&router, Method::GET, "/api/schedules/legacy-started", None).await?;
    assert_eq!(status, StatusCode::OK, "{owned}");
    assert_eq!(owned["id"], "legacy-started");
    assert_eq!(owned["nextFireAt"], 4102444800000_i64);
    let (status, history) = send(&router, Method::GET, "/api/schedules/legacy-started/triggers", None).await?;
    assert_eq!(status, StatusCode::OK, "{history}");
    assert_eq!(history["triggers"][0]["id"], "started");
    assert_eq!(history["triggers"][0]["scheduleId"], "legacy-started");
    assert_eq!(history["triggers"][0]["runId"], "existing-run");
    let (status, unclear) = send(&router, Method::GET, "/api/schedules/legacy-unclear/triggers", None).await?;
    assert_eq!(status, StatusCode::OK, "{unclear}");
    assert_eq!(unclear["triggers"][0]["outcome"], "failed");
    assert!(unclear["triggers"][0]["error"].as_str().is_some_and(|error| error.contains("outcome unknown")));
    assert_foreign_schedule_hidden(&router).await?;
    let orphan: (String, Option<String>) = sqlx::query_as("SELECT status,org_id FROM public.scarlett_schedules WHERE id='legacy-orphan'").fetch_one(&fx.pool).await?;
    assert_eq!(orphan, ("paused".to_owned(), None));
    let (status, hidden) = send(&router, Method::GET, "/api/schedules/legacy-orphan", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    assert_migrated_claim_fires_once(&fx, &router).await
}

async fn seed_legacy_schedules(fx: &Fixture) -> TestResult {
    for (project, creator) in [(V1_PROJECT, "local"), (MEMORY_TEST_PROJECT, "local")] {
        sqlx::query("INSERT INTO public.projects (id,org_id,created_by,name) VALUES ($1::uuid,'local',$2,$1::text) ON CONFLICT (id) DO NOTHING")
            .bind(project).bind(creator).execute(&fx.pool).await?;
    }
    for id in ["legacy-started", "legacy-pending", "legacy-unclear", "legacy-orphan"] {
        let project = if id == "legacy-orphan" { "missing" } else { V1_PROJECT };
        sqlx::query("INSERT INTO public.scarlett_schedules (id,target,cron,status,next_fire_at,created_at,updated_at) VALUES ($1,$2,'0 0 1 JAN *','active',4102444800000,1,1)")
            .bind(id).bind(json!({"type":"workflow","workflowId":"code-agent-input-processor","projectId":project,"inputData":{"phase":"input","messages":[{"role":"user","content":"migrated occurrence"}]}}))
            .execute(&fx.pool).await?;
    }
    for (id, schedule, outcome, run) in [
        ("started", "legacy-started", "native-agent-running", Some("existing-run")),
        ("pending", "legacy-pending", "native-agent-pending", None),
        ("unclear", "legacy-unclear", "native-agent-running", None),
    ] {
        sqlx::query("INSERT INTO public.scarlett_schedule_triggers (id,schedule_id,run_id,scheduled_fire_at,actual_fire_at,outcome,trigger_kind) VALUES ($1,$2,$3,1700000000000,1700000000001,$4,'schedule-fire')")
            .bind(id).bind(schedule).bind(run).bind(outcome).execute(&fx.pool).await?;
    }
    Ok(())
}

async fn assert_foreign_schedule_hidden(router: &Router) -> TestResult {
    for (method, path, body) in [
        (Method::GET, "/api/schedules/legacy-started", None),
        (Method::GET, "/api/schedules/legacy-started/triggers", None),
        (Method::PATCH, "/api/schedules/legacy-started", Some(json!({"metadata":{"changed":true}}))),
        (Method::DELETE, "/api/schedules/legacy-started", None),
        (Method::POST, "/api/schedules/legacy-started/pause", None),
        (Method::POST, "/api/schedules/legacy-started/resume", None),
        (Method::POST, "/api/schedules/legacy-started/run", None),
    ] {
        let (status, _, response) = raw_project(router, method, path, Some(MEMORY_TEST_PROJECT), body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {response:?}");
    }
    Ok(())
}

async fn assert_migrated_claim_fires_once(fx: &Fixture, router: &Router) -> TestResult {
    let scope = scarlett_schedules::ProjectScope { org: "local".into(), project: uuid::Uuid::parse_str(V1_PROJECT)? };
    let mut projects = crate::units::agent_controller::test_support::storage_at(&fx.url);
    projects.pool = fx.pool.clone();
    let service = crate::units::schedules::schedules::service(&projects);
    assert_eq!(service.dispatch_due(&scope).await.map_err(|error| format!("{error:?}"))?, 1);
    assert_eq!(service.dispatch_due(&scope).await.map_err(|error| format!("{error:?}"))?, 0);
    let (status, history) = send(router, Method::GET, "/api/schedules/legacy-pending/triggers", None).await?;
    assert_eq!(status, StatusCode::OK, "{history}");
    assert_eq!(history["triggers"].as_array().ok_or("missing triggers")?.len(), 1);
    assert_eq!(history["triggers"][0]["outcome"], "published");
    assert_eq!(history["triggers"][0]["scheduledFireAt"], 1700000000000_i64);
    let run_id = history["triggers"][0]["runId"].as_str().ok_or("missing run id")?;
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name='code-agent-input-processor' AND run_id=$1 AND project_id=$2")
        .bind(run_id).bind(V1_PROJECT).fetch_one(&fx.pool).await?;
    assert_eq!(count, 1);
    let (status, schedule) = send(router, Method::GET, "/api/schedules/legacy-pending", None).await?;
    assert_eq!(status, StatusCode::OK, "{schedule}");
    assert_eq!(schedule["nextFireAt"], 4102444800000_i64);
    Ok(())
}

#[tokio::test]
async fn report_schedule_round_trips_through_production_handler() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let body = json!({"id":"daily-review","reportKind":"daily","cron":"0 8 * * *","timezone":"UTC"});
    let (status, created) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["reportKind"], "daily");
    let id = created["id"].as_str().ok_or("missing report schedule id")?;
    let (status, fetched) = send(&router, Method::GET, &format!("/api/schedules/{id}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched["reportKind"], "daily");
    assert_eq!(fetched["cron"], "0 8 * * *");
    Ok(())
}

#[tokio::test]
async fn schedule_history_checks_visibility_before_query_validation() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let body = json!({"id":"history-visible","reportKind":"daily","cron":"0 8 * * *"});
    let (status, created) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["id"].as_str().ok_or("missing schedule id")?;
    let visible_path = format!("/api/schedules/{id}/triggers");
    let (status, history) = send(&router, Method::GET, &visible_path, None).await?;
    assert_eq!((status, history), (StatusCode::OK, json!({"triggers":[]})));
    let invalid_query = format!("{visible_path}?limit=invalid");
    let (status, _) = send(&router, Method::GET, &invalid_query, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    for path in [
        "/api/schedules/report_missing/triggers",
        "/api/schedules/report_missing/triggers?limit=invalid",
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!((status, body), (StatusCode::NOT_FOUND, json!({"error":"Schedule not found"})));
    }
    Ok(())
}

#[tokio::test]
async fn one_shot_schedules_reject_invalid_timezones_on_create_and_update() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let run_at = chrono::Utc::now().timestamp_millis() + 86_400_000;
    let mut body = json!({"id":"one-shot-timezone","reportKind":"daily","runAt":run_at,"timezone":"Nowhere/Invalid"});
    let (status, rejected) = send(&router, Method::POST, "/api/schedules", Some(body.clone())).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected["error"], "schedules.create: Invalid timezone: Nowhere/Invalid");
    body["timezone"] = json!("UTC");
    let (status, created) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["id"].as_str().ok_or("missing schedule id")?;
    let path = format!("/api/schedules/{id}");
    let (status, rejected) = send(&router, Method::PATCH, &path, Some(json!({"timezone":"Nowhere/Invalid"}))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected}");
    assert_eq!(rejected["error"], "schedules.update: Invalid timezone: Nowhere/Invalid");
    let (status, stored) = send(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["timezone"], "UTC");
    assert_eq!(stored["nextFireAt"], run_at);
    Ok(())
}

#[tokio::test]
async fn schedule_list_cursor_preserves_order_when_the_boundary_row_is_deleted() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let mut ids = Vec::with_capacity(3);
    for id in ["paged-c", "paged-a", "paged-b"] {
        let body = json!({"id":id,"reportKind":"daily","cron":"0 8 * * *"});
        let (status, created) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        ids.push(created["id"].as_str().ok_or("missing schedule id")?.to_owned());
    }
    ids.sort_unstable();
    let result = sqlx::query("UPDATE public.scarlett_schedules SET created_at=1 WHERE org_id='local' AND project_id=$1")
        .bind(uuid::Uuid::parse_str(V1_PROJECT)?)
        .execute(&fx.pool).await?;
    assert_eq!(result.rows_affected(), 3);
    let (status, headers, bytes) = raw(&router, Method::GET, "/api/schedules?limit=1", None).await?;
    assert_eq!(status, StatusCode::OK);
    let first: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(first.as_object().ok_or("expected schedule list envelope")?.len(), 1);
    assert_eq!(first["schedules"].as_array().ok_or("expected schedule list")?.len(), 1);
    assert_eq!(first["schedules"][0]["id"], ids[0]);
    let cursor = headers.get("x-next-cursor").ok_or("missing schedule cursor")?.to_str()?;
    let (status, deleted) = send(&router, Method::DELETE, &format!("/api/schedules/{}", ids[0]), None).await?;
    assert!(status.is_success(), "{deleted}");
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("cursor", cursor);
    query.append_pair("limit", "2");
    let path = format!("/api/schedules?{}", query.finish());
    let (status, headers, bytes) = raw(&router, Method::GET, &path, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(headers.get("x-next-cursor").is_none());
    let last: Value = serde_json::from_slice(&bytes)?;
    let last = last["schedules"].as_array().ok_or("expected schedule list")?;
    assert_eq!(last.iter().map(|row| row["id"].as_str()).collect::<Vec<_>>(),
        vec![Some(ids[1].as_str()), Some(ids[2].as_str())]);
    Ok(())
}

#[tokio::test]
async fn due_report_schedule_persists_report_in_project_scope() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let project = uuid::Uuid::parse_str(V1_PROJECT)?;
    let scope = scarlett_schedules::ports::ProjectScope { org: "local".into(), project };
    let run_at = chrono::Utc::now().timestamp_millis() + 60_000;
    let body = json!({"id":"due-review","reportKind":"weekly","runAt":run_at});
    let (status, created) = send(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let due = chrono::Utc::now().timestamp_millis() - 1_000;
    let changed = sqlx::query("UPDATE public.scarlett_schedules SET next_fire_at=$1, run_at=$1 WHERE org_id=$2 AND project_id=$3")
        .bind(due).bind(&scope.org).bind(project).execute(&fx.pool).await?;
    assert_eq!(changed.rows_affected(), 1);
    let mut projects = crate::units::agent_controller::test_support::storage_at(&fx.url);
    projects.pool = fx.pool.clone();
    let service = crate::units::schedules::schedules::service(&projects);
    assert_eq!(service.dispatch_due(&scope).await.map_err(|error| format!("{error:?}"))?, 1);
    let row: (String, chrono::DateTime<chrono::Utc>, Value) = sqlx::query_as(
        "SELECT report_kind, scheduled_at, report FROM public.factory_scheduled_reports WHERE org_id=$1 AND project_id=$2",
    ).bind(&scope.org).bind(project).fetch_one(&fx.pool).await?;
    assert_eq!(row.0, "weekly");
    assert_eq!(row.1.timestamp_millis(), due);
    assert!(row.2["date"].is_string());
    assert!(row.2["published"].is_object());
    let other = uuid::Uuid::parse_str(MEMORY_TEST_PROJECT)?;
    let foreign: i64 = sqlx::query_scalar("SELECT count(*) FROM public.factory_scheduled_reports WHERE org_id=$1 AND project_id=$2")
        .bind(&scope.org).bind(other).fetch_one(&fx.pool).await?;
    assert_eq!(foreign, 0);
    Ok(())
}

#[tokio::test]
async fn production_router_creates_and_reads_normalized_workflow_schedule() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let run_at = chrono::Utc::now().timestamp_millis() + 60_000;
    let body = json!({
        "id": " Route Evidence Schedule ",
        "workflowId": "code-agent-input-processor",
        "runAt": run_at,
        "inputData": {"phase": "input", "messages": [{"role": "user", "content": "route-evidence"}]},
        "metadata": {"source": "mounted-production-router"}
    });

    let (status, created) =
        send(&router, Method::POST, "/api/schedules", Some(body.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], "schedule_route-evidence-schedule");
    assert_eq!(created["workflowId"], "code-agent-input-processor");
    assert_eq!(created["runAt"], run_at);
    assert_eq!(created["nextFireAt"], run_at);
    assert_eq!(created["status"], "active");
    assert_eq!(created["inputData"], body["inputData"]);
    assert_eq!(created["metadata"], body["metadata"]);

    let (status, fetched) = send(
        &router,
        Method::GET,
        "/api/schedules/schedule_route-evidence-schedule",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched, created);

    let mut duplicate = body;
    duplicate["inputData"] = json!({"replacement": true});
    let (status, conflict) = send(&router, Method::POST, "/api/schedules", Some(duplicate)).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    let (status, retained) = send(
        &router,
        Method::GET,
        "/api/schedules/schedule_route-evidence-schedule",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(retained["inputData"], created["inputData"]);
    let (status, paused) = send(
        &router,
        Method::POST,
        "/api/schedules/schedule_route-evidence-schedule/pause",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["status"], "paused");
    let (status, resumed) = send(
        &router,
        Method::POST,
        "/api/schedules/schedule_route-evidence-schedule/resume",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(resumed["status"], "active");
    Ok(())
}

#[tokio::test]
async fn production_router_posts_stored_mcp_version_snapshot() -> TestResult {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let id = "route-evidence-mcp";
    let base = format!("/api/stored/mcp-clients/{id}");
    let config = json!({
        "id": id,
        "name": "Mounted version target",
        "description": "Stable MCP configuration",
        "servers": {
            "local": {"type": "http", "url": "http://127.0.0.1:43129", "timeout": 1750}
        },
        "authorId": "route-evidence-owner",
        "metadata": {"purpose": "version-post"}
    });

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/mcp-clients",
        Some(config.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], id);
    assert_eq!(created["name"], config["name"]);
    assert_eq!(created["servers"], config["servers"]);

    let (status, version) = send(
        &router,
        Method::POST,
        &format!("{base}/versions"),
        Some(json!({"changeMessage": "Explicit version snapshot"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{version}");
    assert_eq!(version["versionNumber"], 2);
    assert_eq!(version["name"], config["name"]);
    assert_eq!(version["description"], config["description"]);
    assert_eq!(version["servers"], config["servers"]);
    assert_eq!(version["changedFields"], json!([]));
    assert_eq!(version["changeMessage"], "Explicit version snapshot");
    let version_id = version["id"].as_str().ok_or("created version id missing")?;

    let (status, listed) = send(&router, Method::GET, &format!("{base}/versions"), None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed["total"], 2);
    let versions = listed["versions"]
        .as_array()
        .ok_or("versions must be an array")?;
    assert_eq!(versions.len(), 2);
    let posted = versions
        .iter()
        .find(|item| item["id"] == version_id)
        .ok_or("posted MCP version missing from collection")?;
    assert_eq!(posted["versionNumber"], 2);
    assert_eq!(posted["servers"], config["servers"]);
    assert_eq!(posted["changeMessage"], "Explicit version snapshot");

    let (status, retained) =
        send(&router, Method::GET, &format!("{base}?status=draft"), None).await?;
    assert_eq!(status, StatusCode::OK, "{retained}");
    assert_eq!(retained["name"], config["name"]);
    assert_eq!(retained["servers"], config["servers"]);
    Ok(())
}
