use super::{
    BUILDER_ACTION, OTHER_PROJECT, PROJECT, TEMPLATE_ACTION, TEMPLATE_WORKFLOW, mounted_router,
    raw_request_in_project, request,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode},
};
use scarlett_runtime::pg::workflow_history_import::{
    WorkflowHistoryImportPage, import_workflow_history_v1_page,
};
use scarlett_runtime::pg::workflow_run_checkpoints::{
    WorkflowRunCheckpointRequest, write_workflow_run_checkpoint,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;
use std::{error::Error, num::NonZeroU32, process::Command};
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
const TEMPLATE_PATH: &str = "/api/agent-builder/merge-template/runs";

async fn seed_journals(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(r#"
        INSERT INTO public.scarlett_workflow_runs
            (workflow_name, run_id, "resourceId", project_id, status, header, "lastSeq", "startStateSeq", "stateShared",
             "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
        SELECT workflow, run, resource, project, status, header::jsonb, seq, 0, true, seq, 0, 0, 'fixture',
            stamp::timestamp, stamp::timestamp + interval '1 second', display::timestamptz, NULL
        FROM (VALUES
            ('agent-builder-template', 'new-run', 'other', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running","timestamp":51,"__scarlettTemplateOwner":"local"}', 0, '2023-11-14 22:14:00', NULL),
            ('agent-builder-template', 'base-time', 'selected', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running","timestamp":41,"__scarlettTemplateOwner":"local"}', 0, '2023-11-14 22:13:20', NULL),
            ('agent-builder-template', 'no-resource', NULL, '11111111-1111-1111-1111-111111111111', 'pending', '{"status":"pending","timestamp":null,"__scarlettTemplateOwner":"local"}', 0, '2023-11-14 22:12:00', NULL),
            ('agent-builder-template', 'shared', 'selected', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running","timestamp":42,"__scarlettTemplateOwner":"local","parentWorkflow":{"workflowId":"parent-flow","runId":"parent"},"value":{"stale":true},"context":{"stale":true}}', 9, '2023-11-14 22:13:20.000400', '2021-01-01 00:00:00Z'),
            ('agent-builder-template', 'other-status', 'selected', '11111111-1111-1111-1111-111111111111', 'failed', '{"status":"running","timestamp":43,"__scarlettTemplateOwner":"local"}', 0, '2023-11-14 22:13:19', NULL),
            ('agent-builder-template', 'zzz-tied-resource', 'other', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running","timestamp":44,"__scarlettTemplateOwner":"local"}', 0, '2023-11-14 22:13:20', NULL),
            ('workflow-builder', 'foreign', 'selected', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running","timestamp":55}', 0, '2023-11-14 22:15:00', NULL),
            ('code-agent-input-processor', 'generic', 'selected', '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running","timestamp":56}', 0, '2023-11-14 22:15:00', NULL),
            ('parent-flow', 'parent', NULL, '11111111-1111-1111-1111-111111111111', 'running', '{"status":"running"}', 3, '2023-11-14 22:09:00', NULL)
        ) AS r(workflow,run,resource,project,status,header,seq,stamp,display);
        INSERT INTO public.scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, step_id, payload, first_seq)
        SELECT workflow, run, seq, kind, step, payload::jsonb, first_seq FROM (VALUES
            ('parent-flow', 'parent', 1, 'state', NULL, '{"base":"as-of","remove":1,"count":1}', NULL),
            ('parent-flow', 'parent', 2, 'state-draft', NULL, '{"on":{"seq":1},"ops":[{"op":"set","path":["draftBase"],"value":true}]}', NULL),
            ('parent-flow', 'parent', 3, 'state', NULL, '{"base":"too late"}', NULL),
            ('agent-builder-template', 'shared', 1, 'state-base', NULL, '{"workflowName":"parent-flow","runId":"parent","seq":2,"draft":true}', NULL),
            ('agent-builder-template', 'shared', 2, 'step', 'input', '{"status":"success","output":{"from":"input"}}', NULL),
            ('agent-builder-template', 'shared', 3, 'step', 'build', '{"status":"failed","output":"obsolete"}', NULL),
            ('agent-builder-template', 'shared', 4, 'step-patch', 'build', '[{"op":"set","path":["obsoletePatch"],"value":true}]', NULL),
            ('agent-builder-template', 'shared', 5, 'step', 'build', '{"status":"running","output":{"keep":"latest"}}', 3),
            ('agent-builder-template', 'shared', 6, 'step-patch', 'build', '[{"op":"set","path":["status"],"value":"success"},{"op":"set","path":["output","answer"],"value":42}]', NULL),
            ('agent-builder-template', 'shared', 7, 'state-patch', NULL, '[{"op":"set","path":["count"],"value":2},{"op":"delete","path":["remove"]}]', NULL),
            ('agent-builder-template', 'shared', 8, 'state-draft', NULL, '{"state":{"uncommitted":true}}', NULL),
            ('agent-builder-template', 'shared', 9, 'step', 'absent', NULL, NULL)
        ) AS e(workflow,run,seq,kind,step,payload,first_seq);
    "#).execute(pool).await?;
    Ok(())
}

async fn status_as(
    router: &Router,
    method: Method,
    path: &str,
    body: &str,
    project: Option<&str>,
) -> TestResult<StatusCode> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("content-type", "application/json");
    if let Some(project) = project {
        builder = builder.header("x-scarlett-project", project);
    }
    let mut request = builder.body(Body::from(body.to_owned()))?;
    request
        .extensions_mut()
        .insert(crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
            std::net::SocketAddr::from(([127, 0, 0, 1], 4111)),
        ));
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    to_bytes(response.into_body(), 65_536).await?;
    Ok(status)
}

async fn seed_project_run(pool: &PgPool, run_id: &str, project: Option<&str>) -> TestResult {
    let header = json!({
        "runId": run_id,
        "status": "canceled",
        "timestamp": 0,
        "__scarlettTemplateOwner": "local",
        "activeStepsPath": {},
        "serializedStepGraph": super::super::builder_graph(TEMPLATE_WORKFLOW)
            .ok_or("missing builder graph")?,
        "suspendedPaths": {},
        "resumeLabels": {},
        "waitingPaths": {}
    });
    let Some(project) = project else {
        sqlx::query(
            r#"INSERT INTO public.scarlett_workflow_runs
                (workflow_name, run_id, "resourceId", project_id, status, header, "lastSeq", "startStateSeq", "stateShared",
                 "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
            VALUES ($1, $2, 'project-resource', NULL, 'canceled', $3::jsonb, 0, 0, true, 0, 0, 0, 'fixture', now(), now(), NULL, NULL)"#,
        )
        .bind(TEMPLATE_WORKFLOW)
        .bind(run_id)
        .bind(header.to_string())
        .execute(pool)
        .await?;
        return Ok(());
    };
    let steps = Map::new();
    write_workflow_run_checkpoint(
        pool,
        WorkflowRunCheckpointRequest {
            workflow_name: TEMPLATE_WORKFLOW,
            run_id,
            resource_id: Some("project-resource"),
            project_id: Some(project),
            thread_id: None,
            header: &header,
            steps: &steps,
            state: None,
            state_base: None,
            state_patch: None,
            expected_status: None,
            fence: None,
        },
    )
    .await?
    .ok_or("checkpoint not written")?;
    Ok(())
}

#[tokio::test]
async fn builder_list_detail_create_observe_and_resume_are_project_scoped() -> TestResult {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_project_run(&pool, "other-run", Some(OTHER_PROJECT)).await?;
    seed_project_run(&pool, "null-run", None).await?;
    let base = format!("/api/agent-builder/{TEMPLATE_ACTION}");

    for run_id in ["other-run", "null-run"] {
        let (status, body) = raw_request_in_project(
            &router,
            Method::GET,
            &format!("{base}/runs/{run_id}"),
            false,
            String::new(),
            PROJECT,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"], "Workflow run not found");
        for (route, body) in [("observe", "{}"), ("resume", r#"{"resumeData":{}}"#)] {
            assert_eq!(
                status_as(
                    &router,
                    Method::POST,
                    &format!("{base}/{route}?runId={run_id}"),
                    body,
                    Some(PROJECT),
                )
                .await?,
                StatusCode::NOT_FOUND,
                "{route} {run_id}"
            );
        }
    }
    assert_eq!(
        status_as(
            &router,
            Method::GET,
            &format!("{base}/runs/null-run"),
            "",
            Some(OTHER_PROJECT),
        )
        .await?,
        StatusCode::NOT_FOUND
    );
    let (status, own) = raw_request_in_project(
        &router,
        Method::GET,
        &format!("{base}/runs/other-run"),
        false,
        String::new(),
        OTHER_PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{own}");
    assert_eq!(own["runId"], "other-run");
    assert_eq!(
        status_as(
            &router,
            Method::POST,
            &format!("{base}/observe?runId=other-run"),
            "{}",
            Some(OTHER_PROJECT),
        )
        .await?,
        StatusCode::OK
    );
    assert_eq!(
        status_as(
            &router,
            Method::POST,
            &format!("{base}/resume?runId=other-run"),
            r#"{"resumeData":{}}"#,
            Some(OTHER_PROJECT),
        )
        .await?,
        StatusCode::CONFLICT
    );

    let (status, list) = raw_request_in_project(
        &router,
        Method::GET,
        &format!("{base}/runs?summary=true"),
        false,
        String::new(),
        PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list, json!({"runs": [], "total": 0}));
    let (status, other_list) = raw_request_in_project(
        &router,
        Method::GET,
        &format!("{base}/runs?summary=true"),
        false,
        String::new(),
        OTHER_PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other_list}");
    assert_eq!(other_list["total"], 1);
    assert_eq!(other_list["runs"][0]["runId"], "other-run");

    let (status, conflict) = raw_request_in_project(
        &router,
        Method::POST,
        &format!("{base}/create-run?runId=other-run"),
        true,
        json!({}).to_string(),
        PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{conflict}");
    assert_eq!(conflict["error"], "Workflow run ID is unavailable");
    let (status, created) = raw_request_in_project(
        &router,
        Method::POST,
        &format!("{base}/create-run?runId=project-created"),
        true,
        json!({}).to_string(),
        PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created, json!({"runId":"project-created"}));
    assert_eq!(
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT project_id::text FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(TEMPLATE_WORKFLOW)
        .bind("project-created")
        .fetch_one(&pool)
        .await?,
        Some(PROJECT.to_owned())
    );
    assert_eq!(
        status_as(
            &router,
            Method::GET,
            &format!("{base}/runs/project-created"),
            "",
            Some(OTHER_PROJECT),
        )
        .await?,
        StatusCode::NOT_FOUND
    );
    let (status, other_list) = raw_request_in_project(
        &router,
        Method::GET,
        &format!("{base}/runs?summary=true"),
        false,
        String::new(),
        OTHER_PROJECT,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other_list}");
    assert_eq!(other_list["total"], 1);
    assert_eq!(other_list["runs"][0]["runId"], "other-run");
    assert_eq!(
        status_as(
            &router,
            Method::GET,
            &format!("{base}/runs/other-run"),
            "",
            None,
        )
        .await?,
        StatusCode::BAD_REQUEST
    );
    Ok(())
}

async fn get(router: &Router, path: &str) -> TestResult<Value> {
    let (status, body) = request(router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {body}");
    Ok(body)
}
async fn get_status(router: &Router, path: &str, expected: StatusCode) -> TestResult<Value> {
    let (status, body) = request(router, Method::GET, path, None).await?;
    assert_eq!(status, expected, "{path}: {body}");
    Ok(body)
}

fn run_ids(body: &Value) -> TestResult<Vec<&str>> {
    body["runs"]
        .as_array()
        .ok_or("missing runs array")?
        .iter()
        .map(|run| {
            assert_eq!(run["storageVersion"], 2, "{run}");
            run["runId"].as_str().ok_or_else(|| "missing runId".into())
        })
        .collect()
}

#[tokio::test]
async fn template_run_list_filters_foreign_owner_before_count_and_pagination() -> TestResult {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_journals(&pool).await?;
    sqlx::query(r#"
        INSERT INTO public.scarlett_workflow_runs
            (workflow_name, run_id, "resourceId", project_id, status, header, "lastSeq", "startStateSeq", "stateShared",
             "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt", "createdAtZ", "updatedAtZ")
        VALUES ('agent-builder-template', 'private-to-other', 'only-foreign', '11111111-1111-1111-1111-111111111111', 'running',
            '{"status":"running","timestamp":100,"__scarlettTemplateOwner":"someone-else"}',
            0, 0, true, 0, 0, 0, 'fixture', '2023-11-14 22:16:00', '2023-11-14 22:16:00', NULL, NULL),
        ('agent-builder-template', 'private-matching-filter', 'selected', '11111111-1111-1111-1111-111111111111', 'running',
            '{"status":"running","timestamp":101,"__scarlettTemplateOwner":"someone-else"}',
            0, 0, true, 0, 0, 0, 'fixture', '2023-11-14 22:17:00', '2023-11-14 22:17:00', NULL, NULL);
    "#).execute(&pool).await?;
    let page = get(
        &router,
        &format!(
            "{TEMPLATE_PATH}?summary=true&perPage=2&page=0&resourceId=selected&status=running"
        ),
    )
    .await?;
    assert_eq!(page["total"], 2);
    assert_eq!(run_ids(&page)?, ["shared", "base-time"]);
    let all = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&resourceId=selected&status=running"),
    )
    .await?;
    assert_eq!(all["total"], 2);
    assert_eq!(run_ids(&all)?, ["shared", "base-time"]);
    let foreign_only = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&resourceId=only-foreign&status=running"),
    )
    .await?;
    assert_eq!(foreign_only, json!({"runs": [], "total": 0}));
    Ok(())
}

#[tokio::test]
async fn runs_list_pages_checkpoint_headers_by_raw_created_at() -> TestResult {
    if running_in_zone(
        "runs_list_pages_checkpoint_headers_by_raw_created_at",
        "UTC",
    )? {
        return Ok(());
    }
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_journals(&pool).await?;
    let first = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&page=0&perPage=2"),
    )
    .await?;
    assert_eq!(first["total"], 6);
    assert_eq!(run_ids(&first)?, ["new-run", "shared"]);
    assert_eq!(
        first["runs"][1],
        json!({
            "workflowName":TEMPLATE_WORKFLOW,"runId":"shared","resourceId":"selected",
            "snapshot":{"status":"running","timestamp":42},"createdAt":"2021-01-01T00:00:00.000Z",
            "updatedAt":"2023-11-14T22:13:21.000Z","storageVersion":2
        })
    );
    let second = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&perPage=0x2&limit=1&offset=3"),
    )
    .await?;
    assert_eq!(second["total"], 6);
    assert_eq!(run_ids(&second)?, ["base-time", "zzz-tied-resource"]);
    assert_eq!(
        second["runs"][0]["snapshot"],
        json!({"status":"running","timestamp":41})
    );
    assert_eq!(second["runs"][0]["createdAt"], "2023-11-14T22:13:20.000Z");
    let empty = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&page=3&perPage=2"),
    )
    .await?;
    assert_eq!(empty, json!({"runs":[],"total":6}));
    let whole = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&limit=1&resourceId="),
    )
    .await?;
    assert_eq!(whole["total"], 6);
    assert_eq!(
        run_ids(&whole)?,
        [
            "new-run",
            "shared",
            "base-time",
            "zzz-tied-resource",
            "other-status",
            "no-resource"
        ]
    );
    assert_eq!(whole["runs"][5]["snapshot"], json!({"status":"pending"}));
    assert_eq!(whole["runs"][5].get("resourceId"), Some(&Value::Null));
    let left = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&page=0&perPage=3"),
    )
    .await?;
    let right = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&page=1&perPage=3"),
    )
    .await?;
    assert_eq!(run_ids(&left)?, ["new-run", "shared", "base-time"]);
    assert_eq!(
        run_ids(&right)?,
        ["zzz-tied-resource", "other-status", "no-resource"]
    );
    let builder = get(
        &router,
        &format!("/api/agent-builder/{BUILDER_ACTION}/runs?summary=true"),
    )
    .await?;
    assert_eq!(run_ids(&builder)?, ["foreign"]);
    let generic_template = get_status(
        &router,
        &format!("/api/workflows/{TEMPLATE_WORKFLOW}/runs?summary=true"),
        StatusCode::NOT_FOUND,
    )
    .await?;
    assert_eq!(generic_template, json!({"error":"Workflow not found"}));
    Ok(())
}

#[tokio::test]
async fn runs_list_composes_filters_and_compares_untruncated_dates() -> TestResult {
    if running_in_zone(
        "runs_list_composes_filters_and_compares_untruncated_dates",
        "UTC",
    )? {
        return Ok(());
    }
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_journals(&pool).await?;
    let filtered = format!(
        "{TEMPLATE_PATH}?summary=true&status=running&resourceId=selected&fromDate=Nov%2014%202023%20GMT"
    );
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(&filtered)
        .header("host", "localhost")
        .header("origin", "http://localhost")
        .header("x-resource-id", "other")
        .header("x-scarlett-project", super::PROJECT)
        .body(Body::empty())?;
    request
        .extensions_mut()
        .insert(crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
            std::net::SocketAddr::from(([127, 0, 0, 1], 4111)),
        ));
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(body["total"], 2);
    assert_eq!(run_ids(&body)?, ["shared", "base-time"]);
    let exact = get(
        &router,
        &format!("{filtered}&toDate=2023-11-14T22:13:20.000900Z"),
    )
    .await?;
    assert_eq!(exact["total"], 1);
    assert_eq!(run_ids(&exact)?, ["base-time"]);
    let from = format!(
        "{TEMPLATE_PATH}?status=running&resourceId=selected&summary=true&fromDate=2023-11-14T22:13:20"
    );
    let exact = get(&router, &format!("{from}.000900Z")).await?;
    assert_eq!(exact["total"], 2);
    assert_eq!(run_ids(&exact)?, ["shared", "base-time"]);
    let above = get(&router, &format!("{from}.001Z")).await?;
    assert_eq!(above, json!({"runs":[],"total":0}));
    let generic = get(
        &router,
        "/api/workflows/code-agent-input-processor/runs?summary=true&status=running",
    )
    .await?;
    assert_eq!(run_ids(&generic)?, ["generic"]);
    Ok(())
}

#[tokio::test]
async fn runs_list_materializes_checkpoint_patches_and_referenced_draft() -> TestResult {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_journals(&pool).await?;
    let body = get(
        &router,
        &format!("{TEMPLATE_PATH}?resourceId=selected&status=running&summary=false"),
    )
    .await?;
    assert_eq!(run_ids(&body)?, ["shared", "base-time"]);
    assert_eq!(body["total"], 2);
    assert_eq!(
        body["runs"][0]["snapshot"],
        json!({
            "status":"running", "timestamp":42, "parentWorkflow":{"workflowId":"parent-flow","runId":"parent"},
            "context":{"input":{"status":"success","output":{"from":"input"}},
                "build":{"status":"success","output":{"keep":"latest","answer":42}}},
            "value":{"base":"as-of","draftBase":true,"count":2}
        })
    );
    let mut tx = pool.begin().await?;
    sqlx::raw_sql(r#"
        INSERT INTO public.scarlett_workflow_run_entries (workflow_name, run_id, seq, kind, payload)
        VALUES ('agent-builder-template', 'shared', 10, 'state-patch', '[{"op":"set","path":["count"],"value":3}]');
        UPDATE public.scarlett_workflow_runs
        SET "lastSeq" = 10, "stateSeq" = 10, status = 'success',
            header = header || '{"status":"success","timestamp":45}'::jsonb
        WHERE workflow_name = 'agent-builder-template' AND run_id = 'shared';
    "#).execute(&mut *tx).await?;
    tx.commit().await?;
    let success = format!("{TEMPLATE_PATH}?resourceId=selected&status=success");
    let summary = get(&router, &format!("{success}&summary=true")).await?;
    assert_eq!(run_ids(&summary)?, ["shared"]);
    assert_eq!(
        summary["runs"][0]["snapshot"],
        json!({"status":"success","timestamp":45})
    );
    let current = get(&router, &success).await?;
    assert_eq!(run_ids(&current)?, ["shared"]);
    assert_eq!(
        current["runs"][0]["snapshot"]["value"],
        json!({"base":"as-of","draftBase":true,"count":3})
    );
    let still_running = get(
        &router,
        &format!("{TEMPLATE_PATH}?resourceId=selected&status=running"),
    )
    .await?;
    assert_eq!(run_ids(&still_running)?, ["base-time"]);
    assert_eq!(
        still_running["runs"][0]["snapshot"],
        body["runs"][1]["snapshot"]
    );
    Ok(())
}

#[tokio::test]
async fn runs_list_invalid_queries_fail_before_unknown_action() -> TestResult {
    let (_db, router) = mounted_router().await?;
    let (status, body) = request(&router, Method::GET,
        "/api/agent-builder/no-such-action/runs?summary=true&summary=false&fromDate=bleh&limit=1.5&page=-1&resourceId=x&resourceId=y", None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Invalid query parameters","issues":[
            {"field":"page","message":"Too small: expected number to be >=0"},
            {"field":"limit","message":"Invalid input: expected int, received number"},
            {"field":"fromDate","message":"Invalid input: expected date, received Date"},
            {"field":"resourceId","message":"Invalid input: expected string, received array"},
            {"field":"summary","message":"Invalid input: expected boolean, received array"}
        ]})
    );
    let (status, body) = request(
        &router,
        Method::GET,
        "/api/agent-builder/no-such-action/runs?limit=",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Invalid agent-builder action: no-such-action"})
    );
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("{TEMPLATE_PATH}?summary%5Bmode%5D=true&status=unknown"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error":"Invalid query parameters","issues":[
            {"field":"status","message":"Invalid option: expected one of \"running\"|\"waiting\"|\"suspended\"|\"success\"|\"failed\"|\"canceled\"|\"pending\"|\"bailed\"|\"tripwire\"|\"paused\"|\"skipped\""},
            {"field":"summary","message":"Invalid input: expected boolean, received string"}
        ]})
    );
    for (query, message) in [
        ("perPage=", "perPage must be a positive integer"),
        (
            "page=9007199254740991&perPage=2",
            "Workflow run page offset exceeds the safe integer range",
        ),
    ] {
        let (status, body) = request(
            &router,
            Method::GET,
            &format!("{TEMPLATE_PATH}?{query}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(body, json!({"error":message}));
    }
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("{TEMPLATE_PATH}?ignored={}", "x".repeat(16_384)),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::URI_TOO_LONG);
    assert_eq!(
        body,
        json!({"error":"Workflow run list query is too large"})
    );
    Ok(())
}

#[tokio::test]
async fn runs_list_reads_older_text_rows_only_after_explicit_import() -> TestResult {
    if running_in_zone(
        "runs_list_reads_older_text_rows_only_after_explicit_import",
        "UTC",
    )? {
        return Ok(());
    }
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    sqlx::raw_sql(r#"
        DROP TABLE IF EXISTS public.scarlett_workflow_snapshot;
        CREATE TABLE public.scarlett_workflow_snapshot (
            workflow_name text NOT NULL, run_id text NOT NULL, snapshot text NOT NULL,
            project_id text, "resourceId" text,
            "createdAt" timestamp NOT NULL, "updatedAt" timestamp NOT NULL,
            PRIMARY KEY (workflow_name, run_id)
        );
        INSERT INTO public.scarlett_workflow_snapshot
            (workflow_name, run_id, snapshot, project_id, "resourceId", "createdAt", "updatedAt") VALUES
            ('agent-builder-template', 'legacy', '{"status":"suspended","timestamp":99,"context":{"input":{"legacy":true}},"__scarlettTemplateOwner":"local"}',
             '11111111-1111-1111-1111-111111111111', 'legacy-list-owner', '1969-12-31 23:59:59.999600', '1970-01-01');
    "#).execute(&pool).await?;
    sqlx::query(r#"
        INSERT INTO public.factory_run_bindings
            (id, org_id, factory_project_id, work_item_id, role, thread_id, resource_id,
             session_id, branch, status, created_at)
        VALUES ('33333333-3333-4333-8333-333333333333', 'local', $1::uuid, 'legacy', 'legacy', '',
                'legacy-list-owner', '', 'legacy', 'active', now())
    "#).bind(PROJECT).execute(&pool).await?;
    let query = format!("{TEMPLATE_PATH}?summary=true&status=suspended&toDate=1970-01-01");
    assert_eq!(get(&router, &query).await?, json!({"total":0,"runs":[]}));
    assert_eq!(
        import_workflow_history_v1_page(&pool, NonZeroU32::MIN).await?,
        WorkflowHistoryImportPage::Progress {
            retired: NonZeroU32::MIN
        }
    );
    assert_eq!(
        import_workflow_history_v1_page(&pool, NonZeroU32::MIN).await?,
        WorkflowHistoryImportPage::Complete
    );
    let source_count: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_snapshot")
            .fetch_one(&pool)
            .await?;
    assert_eq!(source_count, 0);
    sqlx::query("DROP TABLE public.scarlett_workflow_snapshot")
        .execute(&pool)
        .await?;
    assert_eq!(
        get(&router, &query).await?,
        json!({"total":1,"runs":[{
            "workflowName":TEMPLATE_WORKFLOW,"runId":"legacy","resourceId":null,
            "snapshot":{"status":"suspended","timestamp":99},
            "createdAt":"1969-12-31T23:59:59.999Z","updatedAt":"1970-01-01T00:00:00.000Z",
            "storageVersion":2
        }]})
    );
    let wrong_resource = get(&router, &format!("{query}&resourceId=selected")).await?;
    assert_eq!(wrong_resource, json!({"total":0,"runs":[]}));
    let full = get(&router, &format!("{TEMPLATE_PATH}?toDate=1970-01-01")).await?;
    assert_eq!(run_ids(&full)?, ["legacy"]);
    assert_eq!(
        full["runs"][0]["snapshot"],
        json!({
            "status":"suspended","timestamp":99,"context":{"input":{"legacy":true}},"value":{}
        })
    );
    let (status, extreme) = request(
        &router,
        Method::GET,
        &format!("{TEMPLATE_PATH}?summary=true&toDate=-271821-04-20T00:00:00Z"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(extreme, json!({"error":"Error getting workflow runs"}));
    Ok(())
}

fn running_in_zone(test: &str, zone: &str) -> TestResult<bool> {
    if std::env::var("TZ").as_deref() == Ok(zone) {
        return Ok(false);
    }
    let (_, module) = module_path!()
        .split_once("::")
        .ok_or("missing probe module")?;
    let name = format!("{module}::{test}");
    let output = Command::new(std::env::current_exe()?)
        .args(["--exact", &name])
        .env("TZ", zone)
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(true)
}

#[tokio::test]
async fn runs_list_uses_process_timezone_for_raw_timestamps() -> TestResult {
    if running_in_zone(
        "runs_list_uses_process_timezone_for_raw_timestamps",
        "America/New_York",
    )? {
        return Ok(());
    }
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_journals(&pool).await?;
    sqlx::raw_sql(r#"
        UPDATE public.scarlett_workflow_runs SET "resourceId" = 'zone',
            "createdAt" = '2023-11-14 18:00:00', "updatedAt" = '2023-11-14 18:05:00'
        WHERE workflow_name = 'agent-builder-template' AND run_id = 'base-time';
        UPDATE public.scarlett_workflow_runs SET "resourceId" = 'zone', "createdAt" = '2023-11-14 17:00:00'
        WHERE workflow_name = 'agent-builder-template' AND run_id = 'new-run';
        UPDATE public.scarlett_workflow_runs SET "resourceId" = 'zone',
            "createdAt" = '2023-11-14 18:03:00', "updatedAt" = '2023-11-14 18:06:00'
        WHERE workflow_name = 'agent-builder-template' AND run_id = 'shared';
    "#).execute(&pool).await?;
    let query = format!(
        "{TEMPLATE_PATH}?summary=true&resourceId=zone&fromDate=2023-11-14T22:13:20Z&toDate=2023-11-14T23:15:00Z"
    );
    let body = get(&router, &query).await?;
    assert_eq!(body["total"], 2);
    assert_eq!(run_ids(&body)?, ["shared", "base-time"]);
    assert_eq!(body["runs"][0]["createdAt"], "2021-01-01T00:00:00.000Z");
    assert_eq!(body["runs"][0]["updatedAt"], "2023-11-14T23:06:00.000Z");
    assert_eq!(body["runs"][1]["createdAt"], "2023-11-14T23:00:00.000Z");
    assert_eq!(body["runs"][1]["updatedAt"], "2023-11-14T23:05:00.000Z");
    Ok(())
}

#[tokio::test]
async fn runs_list_rejects_oversize_results_and_journals_without_successful_truncation()
-> TestResult {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_journals(&pool).await?;
    sqlx::query(
        r#"
        INSERT INTO public.scarlett_workflow_runs
            (workflow_name, run_id, project_id, status, header, "lastSeq", "startStateSeq", "stateShared",
             "stateSeq", "statePatchCount", "statePatchBytes", "runToken", "createdAt", "updatedAt")
        SELECT 'agent-builder-template', 'extra-' || id, '11111111-1111-1111-1111-111111111111', 'pending', '{"status":"pending","__scarlettTemplateOwner":"local"}'::jsonb,
            0, 0, false, 0, 0, 0, 'extra-' || id, '2020-01-01', '2020-01-01'
        FROM generate_series(1, 495) AS id
    "#,
    )
    .execute(&pool)
    .await?;
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("{TEMPLATE_PATH}?summary=true"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({"error":"Workflow run list exceeds the read budget"})
    );
    let paged = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&perPage=1&page=0"),
    )
    .await?;
    assert_eq!(paged["total"], 501);
    assert_eq!(run_ids(&paged)?, ["new-run"]);
    sqlx::query(r#"UPDATE public.scarlett_workflow_run_entries SET payload = jsonb_build_object('status', 'success', 'output', repeat('x', 8388608))
        WHERE workflow_name = $1 AND run_id = 'shared' AND seq = 2"#)
        .bind(TEMPLATE_WORKFLOW).execute(&pool).await?;
    let filtered = format!("{TEMPLATE_PATH}?resourceId=selected&status=running");
    let (status, body) = request(&router, Method::GET, &filtered, None).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({"error":"Workflow run list exceeds the read budget"})
    );
    let summary = get(&router, &format!("{filtered}&summary=true")).await?;
    assert_eq!(summary["total"], 2);
    assert_eq!(run_ids(&summary)?, ["shared", "base-time"]);
    let healthy_page = get(&router, &format!("{filtered}&page=1&perPage=1")).await?;
    assert_eq!(healthy_page["total"], 2);
    assert_eq!(run_ids(&healthy_page)?, ["base-time"]);
    sqlx::query(
        r#"UPDATE public.scarlett_workflow_runs
        SET header = header || jsonb_build_object('large', repeat('x', 8388608))
        WHERE workflow_name = $1 AND run_id = 'base-time'"#,
    )
    .bind(TEMPLATE_WORKFLOW)
    .execute(&pool)
    .await?;
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("{filtered}&page=1&perPage=1"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({"error":"Workflow run list exceeds the read budget"})
    );
    let summary = get(
        &router,
        &format!("{filtered}&summary=true&page=1&perPage=1"),
    )
    .await?;
    assert_eq!(summary["total"], 2);
    assert_eq!(run_ids(&summary)?, ["base-time"]);
    Ok(())
}

#[tokio::test]
async fn runs_list_summary_uses_headers_but_full_list_requires_journal_storage() -> TestResult {
    let (db, router) = mounted_router().await?;
    let pool = PgPool::connect(&db.url()).await?;
    seed_journals(&pool).await?;
    let (status, created) = request(
        &router,
        Method::POST,
        &format!("/api/agent-builder/{TEMPLATE_ACTION}/create-run"),
        Some(json!({"runId":"newly-created","resourceId":"created-resource"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["runId"], "newly-created");
    let new = get(
        &router,
        &format!("{TEMPLATE_PATH}?resourceId=created-resource"),
    )
    .await?;
    assert_eq!(run_ids(&new)?, ["newly-created"]);
    assert_eq!(new["runs"][0]["snapshot"]["status"], "pending");
    sqlx::query("DROP TABLE public.scarlett_workflow_run_entries")
        .execute(&pool)
        .await?;
    for query in ["", "?page=0&perPage=1"] {
        let (status, body) = request(
            &router,
            Method::GET,
            &format!("{TEMPLATE_PATH}{query}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body, json!({"error":"Error getting workflow runs"}));
    }
    let first = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&page=0&perPage=1"),
    )
    .await?;
    assert_eq!(first["total"], 7);
    assert_eq!(run_ids(&first)?, ["newly-created"]);
    let summary = get(
        &router,
        &format!("{TEMPLATE_PATH}?summary=true&resourceId=selected&status=running"),
    )
    .await?;
    assert_eq!(run_ids(&summary)?, ["shared", "base-time"]);
    sqlx::query("DROP TABLE public.scarlett_workflow_runs")
        .execute(&pool)
        .await?;
    let (status, body) = request(
        &router,
        Method::GET,
        &format!("{TEMPLATE_PATH}?summary=true"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error":"Error getting workflow runs"}));
    Ok(())
}
