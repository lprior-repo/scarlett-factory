use super::*;

const ANONYMOUS: &str = "anonymous";
use axum::{
    Json,
    middleware::{Next, from_fn},
    response::IntoResponse as _,
};
use scarlett_runtime::pg::mcp_server::{
    NewTask, ProjectRef, TaskFilter, TaskStatus, insert_task, list_tasks, recover_expired,
};
use std::sync::{Arc, Mutex, PoisonError};

const TASKS: &str = "/api/mcp/scarlett/tasks";
const TASKS_EXTENSION: &str = "io.modelcontextprotocol/tasks";

const ASK: &str = "8BIKpKRdi6FMio68DbxJYwPVRZb7yBA5xGx1qkyI40Y";

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

fn taken(calls: &Calls) -> Vec<(String, Value)> {
    std::mem::take(&mut *calls.lock().unwrap_or_else(PoisonError::into_inner))
}

fn with_approval_workflow(router: Router, pool: sqlx::PgPool, calls: Calls) -> Router {
    router.layer(from_fn(move |request: Request<Body>, next: Next| {
        let (pool, calls) = (pool.clone(), Arc::clone(&calls));
        async move {
            let Some(route) = request
                .uri()
                .path()
                .strip_prefix("/api/workflows/approval/")
                .map(str::to_owned)
            else {
                return next.run(request).await;
            };
            let target = request.uri().to_string();
            if request.method() == Method::GET {
                let run = route.strip_prefix("runs/").unwrap_or_default();
                let status = sqlx::query_scalar::<_, String>(
                    "SELECT status FROM public.scarlett_workflow_runs
                     WHERE workflow_name = 'approval' AND run_id = $1",
                )
                .bind(run)
                .fetch_one(&pool)
                .await;
                return match status {
                    Ok(status) => Json(json!({
                        "runId":run,
                        "status":status,
                        "payload":{"release":1},
                        "result":{"approved":true},
                        "steps":{"ask":{
                            "status":"suspended",
                            "suspendedAt":1_700_000_000_000_i64,
                            "suspendPayload":{
                                "message":"Ship it?",
                                "__workflow_meta":{"path":["nested"]}
                            }
                        }}
                    }))
                    .into_response(),
                    Err(_) => StatusCode::NOT_FOUND.into_response(),
                };
            }
            let (run, status) = match route.strip_prefix("runs/") {
                Some(rest) => (rest.strip_suffix("/cancel").unwrap_or(rest), "canceled"),
                None => (
                    request
                        .uri()
                        .query()
                        .and_then(|query| query.strip_prefix("runId="))
                        .unwrap_or_default(),
                    "success",
                ),
            };
            let updated = sqlx::query(
                "UPDATE public.scarlett_workflow_runs SET status = $2
                 WHERE workflow_name = 'approval' AND run_id = $1",
            )
            .bind(run.to_owned())
            .bind(status)
            .execute(&pool)
            .await;
            let body = to_bytes(request.into_body(), 65536)
                .await
                .unwrap_or_default();
            calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((target, serde_json::from_slice(&body).unwrap_or_default()));
            match updated {
                Ok(_) => Json(json!({"message":"done"})).into_response(),
                Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
            }
        }
    }))
}

async fn seed(pool: &sqlx::PgPool, project: &str, key: &str, status: &str) -> TestResult {
    seed_leased(pool, project, key, status, "fixture-server", -1_000).await
}

async fn seed_leased(
    pool: &sqlx::PgPool,
    project: &str,
    key: &str,
    status: &str,
    owner_id: &str,
    lease_ms: i64,
) -> TestResult {
    let identity = mcp_identity(project)?;
    let owner = crate::units::builtin_mcp::tasks::hash(&identity);
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
            (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared",
             "stateSeq", "statePatchCount", "statePatchBytes", "runToken",
             "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
         VALUES ('approval', $1, $2, jsonb_build_object('status', $2::text), 1, 0, false,
             0, 0, 0, 'test-token', now() AT TIME ZONE 'UTC', now() AT TIME ZONE 'UTC', now(), now())"#,
    )
    .bind(format!("run-{key}"))
    .bind(status)
    .execute(pool)
    .await?;
    insert_task(
        pool,
        ProjectRef {
            org_id: "local",
            project_id: project,
        },
        &NewTask {
            task_key: key,
            server_id: "scarlett",
            surface: "start_workflow",
            workflow_name: "approval",
            run_id: &format!("run-{key}"),
            principal_key: &owner,
            client_label: Some(&identity),
            ttl_ms: 86_400_000,
            owner_id,
            lease_ms,
        },
    )
    .await?;
    Ok(())
}

async fn post(router: &Router, path: &str, body: Value) -> TestResult<(StatusCode, Value)> {
    send(router, Method::POST, &format!("{TASKS}/{path}"), Some(body)).await
}

async fn keys(router: &Router, query: &str) -> TestResult<(Vec<String>, Value)> {
    let (status, listed) = send(router, Method::GET, &format!("{TASKS}?{query}"), None).await?;
    assert_eq!(status, StatusCode::OK, "{query}: {listed}");
    let keys = listed["tasks"]
        .as_array()
        .ok_or("no tasks")?
        .iter()
        .filter_map(|task| task["taskKey"].as_str().map(str::to_owned))
        .collect();
    Ok((keys, listed["nextCursor"].clone()))
}

#[tokio::test]
async fn a_started_workflow_is_a_task_that_outlives_the_server() -> TestResult {
    let fx = fixture().await?;
    let base = router_for(&fx).await?;
    let server = hosted(base.clone(), HostOptions::default());
    let router = in_project(&fx, server.clone(), PROJECT).await?;
    let capabilities = json!({"extensions":{(TASKS_EXTENSION):{}}});
    let start = |workflow: &str| {
        json!({"name":"start_workflow","arguments":{"workflowId":workflow,"inputData":{
            "phase":"outputStep","messages":[],"systemMessages":[],"stepNumber":9
        }}})
    };
    let (status, started) = modern(
        &router,
        "tools/call",
        Some("start_workflow"),
        capabilities.clone(),
        start("code-agent-output-processor"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{started}");
    let started = &started["result"];
    assert_eq!(started["resultType"], "task", "{started}");
    assert_eq!(started["ttlMs"], 86_400_000);
    assert_eq!(started["pollIntervalMs"], 2000);
    let id = started["taskId"].as_str().ok_or("no task id")?;

    let read = || {
        modern(
            &router,
            "tasks/get",
            Some(id),
            json!({}),
            json!({"taskId":id}),
        )
    };
    let finished = timeout(Duration::from_secs(20), async {
        loop {
            let (_, task) = read().await?;
            if task["result"]["status"] != "working" {
                return Ok::<_, Box<dyn std::error::Error>>(task["result"].clone());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await??;
    assert_eq!(finished["status"], "completed", "{finished}");
    assert_eq!(finished["result"]["isError"], false);
    let text = finished["result"]["content"][0]["text"]
        .as_str()
        .ok_or("no result text")?;
    let output: Value = serde_json::from_str(text)?;
    assert_eq!(output["status"], "success");
    assert_eq!(output["result"]["stepNumber"], 9);

    let restarted = in_project(&fx, hosted(base.clone(), HostOptions::default()), PROJECT).await?;
    let (status, found) = post(&restarted, "find", json!({"taskId":id})).await?;
    assert_eq!(status, StatusCode::OK, "{found}");
    let task = &found["task"];
    assert_eq!(task["status"], "completed");
    assert_eq!(task["surface"], "start_workflow");
    assert_eq!(task["principalKey"], mcp_owner(PROJECT)?);
    assert_eq!(task["clientLabel"], mcp_identity(PROJECT)?);
    assert_eq!(task["result"], finished["result"]);
    let (status, listed) = send(&restarted, Method::GET, TASKS, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(
        listed,
        json!({
            "surfaces":[{
                "name":"start_workflow","type":"workflow","mode":"always",
                "recover":true,"required":false,"ttlMs":86_400_000
            }],
            "tasks":[task]
        })
    );
    assert!(!listed.to_string().contains(id));

    let neighbour = in_project(&fx, server.clone(), OTHER_PROJECT).await?;
    let (status, hidden) = post(&neighbour, "find", json!({"taskId":id})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(hidden, json!({"error":"Task not found"}));
    let (_, hidden) = modern(
        &neighbour,
        "tasks/get",
        Some(id),
        json!({}),
        json!({"taskId":id}),
    )
    .await?;
    assert_eq!(
        hidden["error"],
        json!({"code":-32602,"message":"Task not found"})
    );

    let (_, refused) = modern(
        &neighbour,
        "tools/call",
        Some("start_workflow"),
        capabilities,
        start("no-such-workflow"),
    )
    .await?;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert_eq!(keys(&neighbour, "").await?.0, Vec::<String>::new());

    let projectless = mcp_authenticated(&fx, server, PROJECT).await?;
    let (status, _, refused) = raw_project(
        &projectless, Method::POST, &format!("{TASKS}/find"), None, Some(json!({"taskId":id})),
    ).await?;
    let refused: Value = serde_json::from_slice(&refused)?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert_eq!(refused["code"], "project_required");
    let read_only = in_project(
        &fx,
        mount(base, Settings::new(None, ORIGIN, None, true, false)),
        PROJECT,
    )
    .await?;
    let (_, narrowed) = send(&read_only, Method::GET, TASKS, None).await?;
    assert_eq!(narrowed, json!({"surfaces":[],"tasks":[]}));
    Ok(())
}

const PEER: &str = "a7100000-0000-4000-8000-000000000009";

#[tokio::test]
async fn another_credential_in_the_same_project_cannot_read_or_list_tasks() -> TestResult {
    let fx = fixture().await?;
    let base = with_approval_workflow(router_for(&fx).await?, fx.pool.clone(), Calls::default());
    let server = hosted(base, HostOptions::default());
    let router = in_project(&fx, server.clone(), PROJECT).await?;
    let peer = in_project_as(&fx, server, PEER, PROJECT).await?;
    let task_id = "credential-owned-task-id";
    let key = crate::units::builtin_mcp::tasks::hash(task_id);
    seed(&fx.pool, PROJECT, &key, "success").await?;
    assert_eq!(keys(&router, "").await?.0, [key.clone()]);
    assert_eq!(keys(&peer, "").await?.0, Vec::<String>::new());
    let (status, found) = post(&router, "find", json!({"taskId":task_id})).await?;
    assert_eq!(status, StatusCode::OK, "{found}");
    let (status, hidden) = post(&peer, "find", json!({"taskId":task_id})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    assert_eq!(hidden, json!({"error":"Task not found"}));
    let (status, hidden) = post(&peer, &format!("{key}/cancel"), json!({})).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    assert_eq!(hidden, json!({"error":"Task not found"}));
    Ok(())
}

#[tokio::test]
async fn task_lists_filter_and_page_inside_one_project() -> TestResult {
    let fx = fixture().await?;
    let (base, router_pool) = base_with_pool(&fx).await?;
    let base = with_approval_workflow(base, fx.pool.clone(), Calls::default());
    let router = in_project(&fx, hosted(base, HostOptions::default()), PROJECT).await?;
    for (project, key, status) in [
        (PROJECT, "oldest", "suspended"),
        (PROJECT, "middle", "success"),
        (PROJECT, "newest", "running"),
        (OTHER_PROJECT, "hidden", "running"),
    ] {
        seed(&fx.pool, project, key, status).await?;
    }
    assert_eq!(
        keys(&router, "limit=2").await?,
        (
            vec!["newest".to_owned(), "middle".to_owned()],
            json!("middle")
        )
    );
    assert_eq!(
        keys(&router, "limit=2&cursor=middle").await?,
        (vec!["oldest".to_owned()], Value::Null)
    );
    let identity = mcp_identity(PROJECT)?;
    let query = format!("client={identity}");
    assert_eq!(keys(&router, &query).await?.0, ["newest", "middle", "oldest"]);
    for (query, expected) in [
        ("status=input_required", vec!["oldest"]),
        ("status=completed", vec!["middle"]),
        ("surface=start_workflow&key=newest", vec!["newest"]),
        ("surface=another", vec![]),
        ("key=hidden", vec![]),
        ("cursor=hidden", vec![]),
        ("client=someone-else", vec![]),
        ("client=someone-else&status=working", vec![]),
    ] {
        assert_eq!(keys(&router, query).await?.0, expected, "{query}");
    }
    router_pool.close().await;
    let (status, failed) = send(&router, Method::GET, TASKS, None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(failed, json!({"error":"Credential lookup failed"}));
    for (path, body) in [
        ("find", json!({"taskId":"any"})),
        ("newest/cancel", json!({})),
        ("newest/input", json!({"inputResponses":{}})),
    ] {
        let (status, failed) = post(&router, path, body).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert_eq!(
            failed,
            json!({"error":"Credential lookup failed"}),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn answers_resume_or_cancel_the_waiting_run_once() -> TestResult {
    let fx = fixture().await?;
    let calls = Calls::default();
    let base = with_approval_workflow(router_for(&fx).await?, fx.pool.clone(), Arc::clone(&calls));
    let server = hosted(base, HostOptions::default());
    let router = in_project(&fx, server.clone(), PROJECT).await?;
    let neighbour = in_project(&fx, server, OTHER_PROJECT).await?;
    for (key, status) in [
        ("accepted", "suspended"),
        ("declined", "suspended"),
        ("stopped", "running"),
        ("finished", "success"),
    ] {
        seed(&fx.pool, PROJECT, key, status).await?;
    }
    let (_, listed) = send(&router, Method::GET, &format!("{TASKS}?key=accepted"), None).await?;
    assert_eq!(listed["tasks"][0]["status"], "input_required", "{listed}");
    assert_eq!(
        listed["tasks"][0]["inputRequests"],
        json!({(ASK):{
            "method":"elicitation/create",
            "params":{
                "message":"Ship it?",
                "requestedSchema":{"type":"object","properties":{}}
            }
        }})
    );

    let accept = json!({"inputResponses":{(ASK):{"action":"accept","content":{"approved":true}}}});
    let decline = json!({"inputResponses":{(ASK):{"action":"decline"}}});
    let missing = json!({"error":"Task not found"});
    for (path, body) in [
        ("accepted/input", accept.clone()),
        ("stopped/cancel", json!({})),
    ] {
        let (status, hidden) = post(&neighbour, path, body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(hidden, missing, "{path}");
    }
    let (status, _) = post(
        &router,
        "accepted/input",
        json!({"inputResponses":{(ASK):{"action":"perhaps"}}}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, ignored) = post(
        &router,
        "accepted/input",
        json!({"inputResponses":{"stale":{"action":"accept"}}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{ignored}");
    assert_eq!(taken(&calls), []);

    let success = json!({"success":true});
    let (status, done) = post(&router, "accepted/input", accept.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done, success);
    assert_eq!(
        taken(&calls),
        [(
            "/api/workflows/approval/resume?runId=run-accepted".to_owned(),
            json!({"step":["ask","nested"],"resumeData":{"approved":true}})
        )]
    );
    let (status, done) = post(&router, "declined/input", decline.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done, success);
    let (status, done) = post(&router, "stopped/cancel", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done, success);
    assert_eq!(
        taken(&calls),
        [
            (
                "/api/workflows/approval/runs/run-declined/cancel".to_owned(),
                json!({})
            ),
            (
                "/api/workflows/approval/runs/run-stopped/cancel".to_owned(),
                json!({})
            )
        ]
    );
    assert_eq!(
        keys(&router, "status=cancelled").await?.0,
        ["stopped", "declined"]
    );

    for (path, body) in [
        ("accepted/input", accept),
        ("declined/input", decline),
        ("stopped/cancel", json!({})),
        ("finished/cancel", json!({})),
    ] {
        let (status, refused) = post(&router, path, body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(refused, missing, "{path}");
    }
    assert_eq!(taken(&calls), []);
    Ok(())
}

#[tokio::test]
async fn recovery_fails_only_expired_start_leases_and_never_restarts_them() -> TestResult {
    let fx = fixture().await?;
    let calls = Calls::default();
    let base = with_approval_workflow(router_for(&fx).await?, fx.pool.clone(), Arc::clone(&calls));
    let router = in_project(&fx, hosted(base, HostOptions::default()), PROJECT).await?;
    seed(&fx.pool, PROJECT, "crashed", "pending").await?;
    seed_leased(
        &fx.pool,
        PROJECT,
        "own-orphan",
        "pending",
        crate::server_process::owner_id(),
        -1_000,
    )
    .await?;
    insert_task(
        &fx.pool,
        ProjectRef {
            org_id: "local",
            project_id: PROJECT,
        },
        &NewTask {
            task_key: "live",
            server_id: "scarlett",
            surface: "start_workflow",
            workflow_name: "approval",
            run_id: "run-live",
            principal_key: ANONYMOUS,
            client_label: Some("anonymous"),
            ttl_ms: 86_400_000,
            owner_id: crate::server_process::owner_id(),
            lease_ms: 60_000,
        },
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_workflow_runs
            (workflow_name, run_id, status, header, "lastSeq", "startStateSeq", "stateShared",
             "stateSeq", "statePatchCount", "statePatchBytes", "runToken",
             "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
         VALUES ('approval', 'run-live', 'pending', jsonb_build_object('status', 'pending'), 1, 0,
             false, 0, 0, 0, 'test-token', now() AT TIME ZONE 'UTC', now() AT TIME ZONE 'UTC',
             now(), now())"#,
    )
    .execute(&fx.pool)
    .await?;

    let project = ProjectRef {
        org_id: "local",
        project_id: PROJECT,
    };
    let failed = recover_expired(&fx.pool).await?;
    assert_eq!(failed, 2);

    let tasks = list_tasks(&fx.pool, project, "scarlett", &TaskFilter {
        limit: 50,
        ..TaskFilter::default()
    })
    .await?;
    let crashed = tasks
        .iter()
        .find(|task| task.task_key == "crashed")
        .ok_or("crashed task missing")?;
    assert_eq!(crashed.status, TaskStatus::Failed);
    assert!(
        crashed
            .failure
            .as_deref()
            .is_some_and(|message| message.contains("was not restarted")),
        "{crashed:?}"
    );
    let own_orphan = tasks
        .iter()
        .find(|task| task.task_key == "own-orphan")
        .ok_or("own-orphan task missing")?;
    assert_eq!(own_orphan.status, TaskStatus::Failed);
    let live = tasks
        .iter()
        .find(|task| task.task_key == "live")
        .ok_or("live task missing")?;
    assert_eq!(live.status, TaskStatus::Working, "{live:?}");

    let statuses: Vec<(String, String)> = sqlx::query_as(
        "SELECT run_id, status FROM public.scarlett_workflow_runs
         WHERE workflow_name = 'approval'
           AND run_id IN ('run-crashed', 'run-live', 'run-own-orphan')
         ORDER BY run_id",
    )
    .fetch_all(&fx.pool)
    .await?;
    assert_eq!(
        statuses,
        [
            ("run-crashed".to_owned(), "failed".to_owned()),
            ("run-live".to_owned(), "pending".to_owned()),
            ("run-own-orphan".to_owned(), "failed".to_owned())
        ]
    );
    let (_, listed) = send(&router, Method::GET, &format!("{TASKS}?key=crashed"), None).await?;
    assert_eq!(listed["tasks"][0]["status"], "failed", "{listed}");
    assert!(
        listed["tasks"][0]["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("was not restarted")),
        "{listed}"
    );

    assert_eq!(recover_expired(&fx.pool).await?, 0);
    assert!(taken(&calls).is_empty());
    let runs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name = 'approval'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(runs, 3);
    Ok(())
}
