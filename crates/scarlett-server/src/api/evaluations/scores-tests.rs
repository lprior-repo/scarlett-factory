use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::postgres::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tower::ServiceExt;
use uuid::Uuid;

const LOCAL_USER: &str = "local";
const LOCAL_ORG: &str = "local";
const LOCAL_PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000011";
const OTHER_PROJECT_ID: &str = "a1000000-0000-4000-8000-000000000012";
const SCORE_ID: &str = "550e8400-e29b-41d4-a716-446655440000";

#[path = "stored-judge-mounted-tests.rs"]
mod stored_judge;

#[path = "scores-registry-budget-tests.rs"]
mod registry_budget;

#[path = "../stored_resources/stored-version-parent-tests.rs"]
mod stored_version_parent;

#[tokio::test]
async fn scorer_registry_rejects_non_get_methods() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    for path in ["/api/scores/scorers", "/api/scores/scorers/answer-similarity"] {
        for method in [Method::POST, Method::PATCH, Method::DELETE] {
            let (status, body) = send(&router, method.clone(), path, None).await?;
            assert_ne!(status, StatusCode::OK, "{method} {path}: {body}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn scorer_registry_lists_only_registered_and_agent_or_workflow_attached_stored_scorers()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    sqlx::raw_sql(r#"
        INSERT INTO scarlett_scorer_definitions
            (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt")
        VALUES
            ('judge-standalone','published','version-standalone','local','local','a1000000-0000-4000-8000-000000000011',now(),now()),
            ('judge-attached','published','version-attached','local','local','a1000000-0000-4000-8000-000000000011',now(),now()),
            ('judge-workflow','published','version-workflow','local','local','a1000000-0000-4000-8000-000000000011',now(),now());
        INSERT INTO scarlett_scorer_definition_versions
            (id,"scorerDefinitionId","versionNumber",name,description,type,model,instructions,"createdAt")
        VALUES
            ('version-standalone','judge-standalone',1,'Standalone','Standalone judge','llm-judge','{"provider":"openai","name":"gpt-4o-mini"}','Score standalone',now()),
            ('version-attached','judge-attached',1,'Attached','Attached judge','llm-judge','{"provider":"openai","name":"gpt-4o-mini"}','Score attached',now()),
            ('version-workflow','judge-workflow',1,'Workflow','Workflow judge','llm-judge','{"provider":"openai","name":"gpt-4o-mini"}','Score workflow',now());
        INSERT INTO scarlett_agents
            (id,status,"activeVersionId","authorId",visibility,org_id,project_id,"createdAt","updatedAt")
        VALUES ('attached-agent','published','attached-agent-version','local','private','local','a1000000-0000-4000-8000-000000000011',now(),now());
        INSERT INTO scarlett_agent_versions
            (id,"agentId","versionNumber",name,instructions,model,scorers,org_id,project_id,"createdAt")
        VALUES
            ('attached-agent-version','attached-agent',1,'Attached Agent','Use the judge','{}',
             '{"quality":{"scorer":"judge-attached","sampling":{"type":"ratio","rate":1}}}','local','a1000000-0000-4000-8000-000000000011',now());
        ALTER TABLE public.scarlett_workflow_definitions
            ADD COLUMN IF NOT EXISTS "organizationId" text,
            ADD COLUMN IF NOT EXISTS "projectId" text;
        INSERT INTO scarlett_workflow_definitions
            (id,"inputSchema","outputSchema",graph,status,source,org_id,project_id,"createdAt","updatedAt")
        VALUES
            ('attached-workflow','{}','{}',
             '[{"type":"step","step":{"id":"score","scorers":{"quality":{"scorer":"judge-workflow","sampling":{"type":"ratio","rate":1}}}}}]',
             'active','dynamic','local','a1000000-0000-4000-8000-000000000011',now(),now());
    "#)
    .execute(&pool)
    .await?;
    let (status, body) = send(&router, Method::GET, "/api/scores/scorers", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("judge-standalone").is_none(), "{body}");
    let attached = &body["judge-attached"];
    assert_eq!(attached["scorer"]["config"]["id"], "judge-attached");
    assert_eq!(attached["agentIds"], json!(["attached-agent"]));
    assert_eq!(attached["agentNames"], json!(["Attached Agent"]));
    assert_eq!(attached["workflowIds"], json!([]));
    assert_eq!(attached["isRegistered"], false);
    assert_eq!(attached["source"], "stored");
    assert_eq!(attached["sampling"], json!({"type":"ratio","rate":1}));
    let workflow = &body["judge-workflow"];
    assert_eq!(workflow["scorer"]["config"]["id"], "judge-workflow");
    assert_eq!(workflow["agentIds"], json!([]));
    assert_eq!(workflow["agentNames"], json!([]));
    assert_eq!(workflow["workflowIds"], json!(["attached-workflow"]));
    assert_eq!(workflow["isRegistered"], false);
    assert_eq!(workflow["source"], "stored");
    assert_eq!(workflow["sampling"], json!({"type":"ratio","rate":1}));
    let (status, standalone) = send(
        &router,
        Method::GET,
        "/api/scores/scorers/judge-standalone",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(standalone, Value::Null);
    Ok(())
}

#[tokio::test]
async fn scorer_registry_isolates_stored_definitions_and_workflow_ids_by_project()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    // Project A owns judge-a via wf-a; project B owns judge-b via wf-b.
    // judge-null (NULL project) and judge-other-org (different org) must
    // never surface for either project, and wf-a's cross-reference to
    // judge-b must not leak judge-b into project A's response.
    sqlx::raw_sql(r#"
        ALTER TABLE public.scarlett_workflow_definitions
            ADD COLUMN IF NOT EXISTS "organizationId" text,
            ADD COLUMN IF NOT EXISTS "projectId" text;
        INSERT INTO scarlett_scorer_definitions
            (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt")
        VALUES
            ('judge-a','published','version-a','local','local','a1000000-0000-4000-8000-000000000011',now(),now()),
            ('judge-b','published','version-b','local','local','a1000000-0000-4000-8000-000000000012',now(),now()),
            ('judge-null','published','version-null','local','local',NULL,now(),now()),
            ('judge-other-org','published','version-other-org','local','other','a1000000-0000-4000-8000-000000000011',now(),now());
        INSERT INTO scarlett_scorer_definition_versions
            (id,"scorerDefinitionId","versionNumber",name,description,type,model,instructions,"createdAt")
        VALUES
            ('version-a','judge-a',1,'A','A judge','llm-judge','{"provider":"openai","name":"gpt-4o-mini"}','Score A',now()),
            ('version-b','judge-b',1,'B','B judge','llm-judge','{"provider":"openai","name":"gpt-4o-mini"}','Score B',now()),
            ('version-null','judge-null',1,'Null','Null judge','llm-judge','{"provider":"openai","name":"gpt-4o-mini"}','Score null',now()),
            ('version-other-org','judge-other-org',1,'Other','Other judge','llm-judge','{"provider":"openai","name":"gpt-4o-mini"}','Score other',now());
        INSERT INTO scarlett_workflow_definitions
            (id,"inputSchema","outputSchema",graph,status,source,org_id,project_id,"createdAt","updatedAt")
        VALUES
            ('wf-a','{}','{}',
             '[{"type":"step","step":{"id":"score","scorers":{"quality":{"scorer":"judge-a"},"cross":{"scorer":"judge-b"}}}}]',
             'active','dynamic','local','a1000000-0000-4000-8000-000000000011',now(),now()),
            ('wf-b','{}','{}',
             '[{"type":"step","step":{"id":"score","scorers":{"quality":{"scorer":"judge-b"}}}}]',
             'active','dynamic','local','a1000000-0000-4000-8000-000000000012',now(),now()),
            ('wf-null','{}','{}',
             '[{"type":"step","step":{"id":"score","scorers":{"quality":{"scorer":"judge-null"}}}}]',
             'active','dynamic',NULL,NULL,now(),now());
    "#)
    .execute(&pool)
    .await?;

    let (status, body) = send_for_project(
        &router,
        Method::GET,
        "/api/scores/scorers",
        None,
        LOCAL_PROJECT_ID,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["judge-a"]["workflowIds"], json!(["wf-a"]), "{body}");
    assert!(body.get("judge-b").is_none(), "{body}");
    assert!(body.get("judge-null").is_none(), "{body}");
    assert!(body.get("judge-other-org").is_none(), "{body}");

    let (status, body) = send_for_project(
        &router,
        Method::GET,
        "/api/scores/scorers/judge-b",
        None,
        LOCAL_PROJECT_ID,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, Value::Null);

    let (status, body) = send_for_project(
        &router,
        Method::GET,
        "/api/scores/scorers",
        None,
        OTHER_PROJECT_ID,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["judge-b"]["workflowIds"], json!(["wf-b"]), "{body}");
    assert!(body.get("judge-a").is_none(), "{body}");
    assert!(body.get("judge-null").is_none(), "{body}");

    let (status, body) = send_for_project(
        &router,
        Method::GET,
        "/api/scores/scorers/judge-a",
        None,
        OTHER_PROJECT_ID,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, Value::Null);
    Ok(())
}

async fn fixture(db: &ReplayDb) -> Result<(Router, PgPool), Box<dyn Error>> {
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage).layer(axum::Extension(
        crate::units::observability_store::LocalObservabilityForTest,
    ));
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    seed_projects(&pool).await?;
    Ok((router, pool))
}

async fn seed_projects(pool: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(
        "CREATE TABLE IF NOT EXISTS public.projects (id uuid PRIMARY KEY, org_id text NOT NULL, created_by text NOT NULL, name text NOT NULL, created_at timestamptz NOT NULL, updated_at timestamptz NOT NULL)",
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.projects (id,org_id,created_by,name,created_at,updated_at)
           VALUES ($1::uuid,'local','local','Local score fixture',now(),now()),
                  ($2::uuid,'local','local','Other score fixture',now(),now())
           ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(LOCAL_PROJECT_ID)
    .bind(OTHER_PROJECT_ID)
    .execute(pool)
    .await?;
    Ok(())
}

async fn send(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    send_inner(router, method, uri, body, Some(LOCAL_PROJECT_ID)).await
}

async fn send_for_project(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    project_id: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    send_inner(router, method, uri, body, Some(project_id)).await
}

async fn send_without_project(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    send_inner(router, method, uri, body, None).await
}

async fn send_inner(
    router: &Router,
    method: Method,
    uri: &str,
    body: Option<Value>,
    project_id: Option<&str>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost");
    let builder = match project_id {
        Some(project_id) => builder.header("x-scarlett-project", project_id),
        None => builder,
    };
    let request = if let Some(body) = body {
        builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))?
    } else {
        builder.body(Body::empty())?
    };
    send_request(router, request).await
}

async fn send_raw(
    router: &Router,
    method: Method,
    uri: &str,
    raw_body: &str,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(uri)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-scarlett-project", LOCAL_PROJECT_ID)
        .body(Body::from(raw_body.to_string()))?;
    send_request(router, request).await
}

async fn send_request(
    router: &Router,
    request: Request<Body>,
) -> Result<(StatusCode, Value), Box<dyn Error>> {
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4_194_304).await?;
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, value))
}

fn score_body(id: &str, run_id: &str, score: f64, entity_id: &str, entity_type: &str) -> Value {
    json!({"score":{
        "id": id,
        "scorerId": "scorer-1",
        "entityId": entity_id,
        "entityType": entity_type,
        "runId": run_id,
        "score": score,
        "source": "LIVE",
        "input": {"q": "hello"},
        "output": {"ok": true},
        "scorer": {"name": "accuracy"},
        "entity": {"kind": "external"}
    }})
}

async fn insert_score(
    pool: &PgPool,
    id: &str,
    run_id: &str,
    user_id: Option<&str>,
    org_id: Option<&str>,
    score: f64,
    scorer_id: &str,
    entity_id: &str,
    trace_id: Option<&str>,
    span_id: Option<&str>,
) -> Result<(), sqlx::Error> {
    insert_score_in_project(
        pool,
        id,
        run_id,
        user_id,
        org_id,
        score,
        scorer_id,
        entity_id,
        trace_id,
        span_id,
        LOCAL_PROJECT_ID,
    )
    .await
}

async fn insert_score_in_project(
    pool: &PgPool,
    id: &str,
    run_id: &str,
    user_id: Option<&str>,
    org_id: Option<&str>,
    score: f64,
    scorer_id: &str,
    entity_id: &str,
    trace_id: Option<&str>,
    span_id: Option<&str>,
    project_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO scarlett_scorers ("id","userId","organizationId","scorerId","entityId","entityType","runId","traceId","spanId",scorer,"preprocessStepResult","extractStepResult","analyzeStepResult",score,reason,metadata,"preprocessPrompt","extractPrompt","generateScorePrompt","generateReasonPrompt","analyzePrompt","reasonPrompt",input,output,"additionalContext","requestContext",entity,source,"resourceId","threadId","projectId","batchId","datasetId","datasetItemId","createdAt","updatedAt","createdAtZ","updatedAtZ")
VALUES ($1,$2,$3,$4,$5,'EXTERNAL',$6,$7,$8,'{"name":"accuracy"}',NULL,NULL,NULL,$9,NULL,NULL,NULL,NULL,NULL,NULL,NULL,NULL,'{}',$10::jsonb,NULL,NULL,'{"kind":"external"}','LIVE',NULL,NULL,$11,NULL,NULL,NULL,now(),now(),now(),now())"#,
    )
    .bind(id)
    .bind(user_id)
    .bind(org_id)
    .bind(scorer_id)
    .bind(entity_id)
    .bind(run_id)
    .bind(trace_id)
    .bind(span_id)
    .bind(score)
    .bind(sqlx::types::Json(json!({"ok": true})))
    .bind(project_id)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn span_scores_read_scoped_scorer_rows_with_and_without_telemetry()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let uri = "/api/observability/traces/run-a%2Fb/span-x/scores";
    for (id, user, org, trace, span) in [
        ("earlier", "local", "local", "run-a/b", "span-x"),
        ("later", "local", "local", "run-a/b", "span-x"),
        ("another-user", "other", "local", "run-a/b", "span-x"),
        ("another-org", "local", "other", "run-a/b", "span-x"),
        ("another-span", "local", "local", "run-a/b", "other"),
        ("another-trace", "local", "local", "other", "span-x"),
    ] {
        insert_score(
            &pool,
            id,
            "r",
            Some(user),
            Some(org),
            7.5,
            "judge",
            "entity",
            Some(trace),
            Some(span),
        )
        .await?;
    }
    sqlx::query(r#"UPDATE scarlett_scorers SET "createdAt" = '2025-01-01' WHERE id = 'earlier'"#)
        .execute(&pool)
        .await?;
    let (status, body) = send(&router, Method::GET, uri, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["pagination"],
        json!({"page":0,"perPage":10,"total":2,"hasMore":false})
    );
    assert_eq!(body["scores"][0]["id"], "later");
    assert_eq!(body["scores"][1]["id"], "earlier");
    assert_eq!(body["scores"][0]["traceId"], "run-a/b");
    assert_eq!(body["scores"][0]["spanId"], "span-x");
    assert_eq!(body["scores"][0]["score"], 7.5);
    assert!(body.get("deltaCursor").is_none());

    crate::units::observability_store::install(&pool).await?;
    for (page, id) in [(0, "later"), (1, "earlier")] {
        let path = format!("{uri}?page={page}&perPage=1&traceId=other&spanId=other");
        let (status, body) = send(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            body["pagination"],
            json!({"page":page,"perPage":1,"total":2,"hasMore":page == 0})
        );
        assert_eq!(body["scores"].as_array().ok_or("missing scores")?.len(), 1);
        assert_eq!(body["scores"][0]["id"], id);
    }
    Ok(())
}

#[tokio::test]
async fn span_scores_require_project_header() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let (status, body) = send_without_project(
        &router,
        Method::GET,
        "/api/observability/traces/trace-a/span-a/scores",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"})
    );
    Ok(())
}

#[tokio::test]
async fn span_scores_list_only_the_header_project_for_shared_trace_and_span()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    for (id, project_id) in [
        ("local-project-score", LOCAL_PROJECT_ID),
        ("other-project-score", OTHER_PROJECT_ID),
    ] {
        insert_score_in_project(
            &pool,
            id,
            "shared-run",
            Some(LOCAL_USER),
            Some(LOCAL_ORG),
            7.5,
            "judge",
            "entity",
            Some("shared-trace"),
            Some("shared-span"),
            project_id,
        )
        .await?;
    }
    let uri = "/api/observability/traces/shared-trace/shared-span/scores";
    for (project_id, expected_id) in [
        (LOCAL_PROJECT_ID, "local-project-score"),
        (OTHER_PROJECT_ID, "other-project-score"),
    ] {
        let (status, body) = send_for_project(&router, Method::GET, uri, None, project_id).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["pagination"]["total"], json!(1), "{body}");
        let scores = body["scores"].as_array().ok_or("missing scores")?;
        assert_eq!(scores.len(), 1, "{body}");
        assert_eq!(scores[0]["id"], json!(expected_id), "{body}");
    }
    Ok(())
}

#[tokio::test]
async fn span_scores_validate_before_lookup_and_keep_real_empty_pagination()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;
    let uri = "/api/observability/traces/no-trace/no-span/scores";
    for (query, field, message) in [
        ("page=-1", "page", "Too small: expected number to be >=0"),
        (
            "perPage=0",
            "perPage",
            "Too small: expected number to be >=1",
        ),
        (
            "perPage=101",
            "perPage",
            "Too big: expected number to be <=100",
        ),
        (
            "page=abc",
            "page",
            "Invalid input: expected number, received NaN",
        ),
        (
            "perPage=1.5",
            "perPage",
            "Invalid input: expected int, received number",
        ),
    ] {
        let (status, body) = send(&router, Method::GET, &format!("{uri}?{query}"), None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {body}");
        assert_eq!(
            body,
            json!({"error":"Invalid query parameters","issues":[{"field":field,"message":message}]})
        );
    }
    let (status, body) = send(
        &router,
        Method::GET,
        &format!("{uri}?page=1&perPage=2"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"pagination":{"page":1,"perPage":2,"total":0,"hasMore":false},"scores":[]})
    );
    Ok(())
}

fn issue_fields(resp: &Value) -> Vec<String> {
    resp["issues"]
        .as_array()
        .unwrap_or_else(|| panic!("issues array missing in {resp}"))
        .iter()
        .map(|issue| issue["field"].as_str().unwrap_or_default().to_string())
        .collect()
}

#[tokio::test]
async fn local_post_persists_and_readback_all_selectors() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    let run_id = "run-readback";
    let mut post_body = score_body(SCORE_ID, run_id, 91.5, "entity-1", "EXTERNAL");
    post_body["score"]["resourceId"] = json!(OTHER_PROJECT_ID);
    post_body["score"]["projectId"] = json!(OTHER_PROJECT_ID);
    let (status, body) = send(&router, Method::POST, "/api/scores", Some(post_body)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["score"]["id"], json!(SCORE_ID));
    assert_eq!(body["score"]["organizationId"], json!(LOCAL_ORG));
    assert_eq!(body["score"]["score"], json!(91.5));

    let row: (Option<String>, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "userId","organizationId","projectId","resourceId" FROM scarlett_scorers WHERE "id"=$1"#,
    )
    .bind(SCORE_ID)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.0.as_deref(), Some(LOCAL_USER));
    assert_eq!(row.1.as_deref(), Some(LOCAL_ORG));
    assert_eq!(row.2.as_deref(), Some(LOCAL_PROJECT_ID));
    assert_eq!(row.3.as_deref(), Some(OTHER_PROJECT_ID));

    let (status, body) = send(&router, Method::GET, "/api/scores", None).await?;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{body}");

    for uri in [
        format!("/api/scores/run/{run_id}"),
        "/api/scores/scorer/scorer-1".to_string(),
        "/api/scores/entity/EXTERNAL/entity-1".to_string(),
    ] {
        let (status, body) = send(&router, Method::GET, &uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{uri} -> {body}");
        let scores = body["scores"].as_array().expect("scores array");
        assert_eq!(scores.len(), 1, "{uri} -> {body}");
        assert_eq!(scores[0]["id"], json!(SCORE_ID), "{uri}");
        assert_eq!(scores[0]["organizationId"], json!(LOCAL_ORG), "{uri}");
    }
    Ok(())
}

#[tokio::test]
async fn foreign_and_older_rows_are_invisible_and_collisions_do_not_mutate()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    insert_score(
        &pool,
        "foreign-id",
        "run-foreign",
        Some("other-user"),
        Some(LOCAL_ORG),
        10.0,
        "scorer-1",
        "entity-1",
        None,
        None,
    )
    .await?;
    insert_score(
        &pool,
        "legacy-id",
        "run-legacy",
        None,
        Some(LOCAL_ORG),
        20.0,
        "scorer-1",
        "entity-1",
        None,
        None,
    )
    .await?;

    for uri in ["/api/scores/run/run-foreign", "/api/scores/run/run-legacy"] {
        let (status, body) = send(&router, Method::GET, uri, None).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["pagination"]["total"], json!(0), "{uri} -> {body}");
        assert_eq!(body["scores"].as_array().unwrap().len(), 0, "{uri}");
    }

    // Same-key collisions: distinct score values prove the foreign rows are untouched.
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(score_body(
            "foreign-id",
            "run-foreign",
            99.0,
            "entity-1",
            "EXTERNAL",
        )),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], json!("Score ID unavailable"));
    let foreign: (Option<String>, f64, String, String) = sqlx::query_as(
        r#"SELECT "userId",score,"runId","entityId" FROM scarlett_scorers WHERE "id"='foreign-id'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(foreign.0.as_deref(), Some("other-user"));
    assert_eq!(foreign.1, 10.0);
    assert_eq!(foreign.2, "run-foreign");
    assert_eq!(foreign.3, "entity-1");

    let (status, body) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(score_body(
            "legacy-id",
            "run-legacy",
            77.0,
            "entity-1",
            "EXTERNAL",
        )),
    )
    .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], json!("Score ID unavailable"));
    let older_data: (Option<String>, f64, String) = sqlx::query_as(
        r#"SELECT "userId",score,"runId" FROM scarlett_scorers WHERE "id"='legacy-id'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(older_data.0, None);
    assert_eq!(older_data.1, 20.0);
    assert_eq!(older_data.2, "run-legacy");
    Ok(())
}

#[tokio::test]
async fn compare_preserves_pairwise_scorer_sets_and_excludes_foreign_scores()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    let pool = storage.pool.clone();
    seed_projects(&pool).await?;
    sqlx::query(r#"CREATE TABLE scarlett_scorers (id TEXT PRIMARY KEY,"runId" TEXT,"userId" TEXT,"organizationId" TEXT,"projectId" TEXT,"scorerId" TEXT,"entityId" TEXT,entity JSONB,score DOUBLE PRECISION,"createdAt" TIMESTAMP)"#).execute(&pool).await?;
    sqlx::query(r#"CREATE TABLE scarlett_datasets (id TEXT PRIMARY KEY,"organizationId" TEXT,"projectId" TEXT)"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO scarlett_datasets (id,"organizationId","projectId") VALUES ('ds-1','local',$1)"#)
        .bind(LOCAL_PROJECT_ID)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"CREATE TABLE scarlett_experiments (
            id TEXT PRIMARY KEY,
            "datasetId" TEXT NOT NULL REFERENCES scarlett_datasets(id),
            "datasetVersion" INTEGER,
            "organizationId" TEXT,
            "projectId" TEXT
        )"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(r#"CREATE TABLE scarlett_experiment_results ("experimentId" TEXT,"itemId" TEXT,input JSONB,output JSONB,"groundTruth" JSONB,"startedAt" TIMESTAMP,id TEXT,attempt INTEGER,error JSONB,"organizationId" TEXT,"projectId" TEXT)"#).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO scarlett_experiments (id,"datasetId","datasetVersion","organizationId","projectId") VALUES
            ('exp-local','ds-1',1,'local',$1),('exp-other','ds-1',1,'local',$1),('exp-third','ds-1',1,'local',$1)"#,
    )
    .bind(LOCAL_PROJECT_ID)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO scarlett_experiment_results ("experimentId","itemId",input,output,"groundTruth","startedAt",id,"organizationId","projectId") VALUES ('exp-local','item-1','{}','{}',NULL,now(),'res-1','local',$1),('exp-other','item-1','{}','{}',NULL,now(),'res-2','local',$1),('exp-third','item-1','{}','{}',NULL,now(),'res-3','local',$1)"#)
        .bind(LOCAL_PROJECT_ID)
        .execute(&pool)
        .await?;
    // Score entity IDs align with the result item IDs so the compare projection can resolve them.
    sqlx::query(r#"INSERT INTO scarlett_scorers ("id","runId","userId","organizationId","projectId","scorerId","entityId",entity,score,"createdAt") VALUES
        ('s-local','exp-local','local','local',$1,'scorer-1','item-1','{}',91.5,now()),
        ('s-foreign-attempt','exp-local','other-user','local',$1,'scorer-1','item-1','{}',12.5,now()),
        ('s-foreign-only','exp-local','other-user','local',$1,'scorer-2','item-1','{}',5.0,now()),
        ('s-third','exp-third','local','local',$1,'scorer-2','item-1','{}',75.0,now())"#)
        .bind(LOCAL_PROJECT_ID)
        .execute(&pool)
        .await?;

    let router = crate::units::test_app(storage);
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/datasets/ds-1/compare",
        Some(json!({"experimentIds":["exp-local","exp-other","exp-third"]})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let items = body["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{body}");
    assert_eq!(items[0]["itemId"], json!("item-1"), "{body}");
    let results = &items[0]["results"];
    assert_eq!(
        results["exp-local"]["scores"],
        json!({"scorer-1": 91.5, "scorer-2": null}),
        "{body}"
    );
    assert_eq!(results["exp-local"]["output"], json!({}), "{body}");
    // exp-other has a result row for item-1 but no local scores: the shared scorer list fills null.
    assert_eq!(
        results["exp-other"]["scores"],
        json!({"scorer-1": null}),
        "{body}"
    );
    assert_eq!(
        results["exp-third"]["scores"],
        json!({"scorer-1": null, "scorer-2": 75.0}),
        "{body}"
    );
    let text = body.to_string();
    assert!(!text.contains("12.5"), "foreign attempt leaked: {text}");
    Ok(())
}

#[tokio::test]
async fn invalid_requests_return_400() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _pool) = fixture(&db).await?;
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","output":1,"scorer":{}}}),
            "entity",
        ),
        (
            json!({"score":{"entityId":"e","runId":"r","score":1,"source":"LIVE","output":1,"scorer":{}}}),
            "scorerId",
        ),
        (
            json!({"score":{"scorerId":"s","runId":"r","score":1,"source":"LIVE","output":1,"scorer":{}}}),
            "entityId",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","score":1,"source":"LIVE","output":1,"scorer":{}}}),
            "runId",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","source":"LIVE","output":1,"scorer":{}}}),
            "score",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"output":1,"scorer":{}}}),
            "source",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","scorer":{}}}),
            "output",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","output":1}}),
            "scorer",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"BOGUS","output":1,"scorer":{}}}),
            "source",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","output":1,"scorer":[],"entityType":"EXTERNAL"}}),
            "scorer",
        ),
        (
            json!({"score":{"scorerId":"s","entityId":"e","runId":"r","score":1,"source":"LIVE","output":1,"scorer":{},"entityType":"NOPE"}}),
            "entityType",
        ),
    ];
    for (body, field) in cases {
        let (status, resp) = send(&router, Method::POST, "/api/scores", Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field} -> {resp}");
        assert!(
            issue_fields(&resp).contains(&field.to_string()),
            "{field} missing in {resp}"
        );
    }
    // Pagination validation lives on the mounted run route.
    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?page=abc",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
    assert!(issue_fields(&resp).contains(&"page".to_string()), "{resp}");

    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?page=-1",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");

    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?page=1.5",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");

    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?perPage=500",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["pagination"]["perPage"], json!(100));

    let (status, resp) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-inv?perPage=0",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    assert_eq!(resp["pagination"]["perPage"], json!(0));
    Ok(())
}

#[tokio::test]
async fn missing_scorers_table_is_isomorphic_500() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    seed_projects(&storage.pool).await?;
    let router = crate::units::test_app(storage);
    let (status, body) = send(&router, Method::GET, "/api/scores/run/run-1", None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(body["error"], json!("Internal server error"));
    Ok(())
}

#[tokio::test]
async fn omitted_id_and_input_get_generated_defaults() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;

    let no_id_no_input = json!({"score":{"scorerId":"scorer-gen","entityId":"entity-gen","runId":"run-gen","score":42,"source":"LIVE","output":{"ok":true},"scorer":{"name":"gen"},"entity":{"kind":"external"}}});
    let (status, resp) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(no_id_no_input.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{resp}");
    let generated = resp["score"]["id"].as_str().expect("generated id");
    assert!(
        Uuid::parse_str(generated).is_ok(),
        "id must be a generated UUID: {generated}"
    );
    assert_eq!(
        resp["score"]["input"],
        Value::Null,
        "absent input must respond as JSON null: {resp}"
    );
    let persisted: Value = sqlx::query_scalar(r#"SELECT input FROM scarlett_scorers WHERE id=$1"#)
        .bind(generated)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        persisted,
        Value::Null,
        "absent input must persist as JSON null"
    );

    // A second omission must generate a distinct id, not collide on an empty string.
    let (status, resp2) = send(&router, Method::POST, "/api/scores", Some(no_id_no_input)).await?;
    assert_eq!(status, StatusCode::OK, "{resp2}");
    let generated2 = resp2["score"]["id"].as_str().expect("second generated id");
    assert_ne!(generated, generated2, "omitted ids must be unique");

    // An explicit null id is still rejected.
    let null_id = json!({"score":{"id":null,"scorerId":"scorer-gen","entityId":"entity-gen","runId":"run-gen","score":42,"source":"LIVE","output":{"ok":true},"scorer":{"name":"gen"},"entity":{"kind":"external"}}});
    let (status, resp) = send(&router, Method::POST, "/api/scores", Some(null_id)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
    assert!(issue_fields(&resp).contains(&"id".to_string()), "{resp}");
    Ok(())
}

#[tokio::test]
async fn nonfinite_numbers_and_unrepresentable_strings_are_rejected_without_writes()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;

    let cases: Vec<(String, &str, &str)> = vec![
        (
            r#"{"score":{"id":"nf-1","scorerId":"scorer-1","entityId":"entity-1","runId":"run-nf","source":"LIVE","score":1e400,"output":{"ok":true},"scorer":{"name":"a"},"entity":{"kind":"e"}}}"#.to_string(),
            "score",
            "run-nf",
        ),
        (
            r#"{"score":{"id":"sur-1","scorerId":"scorer-1","entityId":"entity-1","runId":"run-sur-id","source":"LIVE","score":1,"output":{"ok":true},"scorer":{"name":"a"},"entity":{"kind":"e"},"input":"\ud800x"}}"#.to_string(),
            "input",
            "run-sur-id",
        ),
        (
            r#"{"score":{"id":"sur-\ud800-2","scorerId":"scorer-1","entityId":"entity-1","runId":"run-sur-id2","source":"LIVE","score":1,"output":{"ok":true},"scorer":{"name":"a"},"entity":{"kind":"e"}}}"#.to_string(),
            "id",
            "run-sur-id2",
        ),
        (
            r#"{"score":{"id":"nul-1","scorerId":"scorer-1","entityId":"entity-1","runId":"run-nul","source":"LIVE","score":1,"output":{"z":"a\u0000b"},"scorer":{"name":"a"},"entity":{"kind":"e"}}}"#.to_string(),
            "output",
            "run-nul",
        ),
    ];
    for (raw, field, run_id) in cases {
        let (status, resp) = send_raw(&router, Method::POST, "/api/scores", &raw).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field} -> {resp}");
        assert!(
            issue_fields(&resp).contains(&field.to_string()),
            "{field} missing in {resp}"
        );
        let count: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM scarlett_scorers WHERE "runId"=$1"#)
                .bind(run_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(
            count, 0,
            "run {run_id} must have no rows after the {field} rejection"
        );
    }

    // A rejected upsert must leave an existing same-key row untouched.
    sqlx::query(r#"INSERT INTO scarlett_scorers (id,"userId","organizationId","projectId","scorerId","entityId","entityType","runId",scorer,score,input,output,source,"createdAt","updatedAt") VALUES ('nul-repl','local','local',$1,'scorer-1','entity-1','EXTERNAL','run-nul-repl','{}',1.0,'{}','{}','LIVE',now(),now())"#)
        .bind(LOCAL_PROJECT_ID)
        .execute(&pool)
        .await?;
    let raw = r#"{"score":{"id":"nul-repl","scorerId":"scorer-1","entityId":"entity-1","runId":"run-nul-repl","source":"LIVE","score":1,"output":{"z":"a\u0000b"},"scorer":{"name":"a"},"entity":{"kind":"e"}}}"#;
    let (status, resp) = send_raw(&router, Method::POST, "/api/scores", raw).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{resp}");
    let row: (f64, Option<String>) =
        sqlx::query_as(r#"SELECT score,"userId" FROM scarlett_scorers WHERE id='nul-repl'"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        row.0, 1.0,
        "existing row must be unchanged by a rejected upsert"
    );
    assert_eq!(row.1.as_deref(), Some(LOCAL_USER));
    Ok(())
}

#[tokio::test]
async fn scorer_route_entity_filters_apply_to_count_and_page() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _pool) = fixture(&db).await?;
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(score_body("flt-1", "run-flt", 0.75, "entity-1", "AGENT")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Type mismatch: the shared predicate must apply entityType to count and page alike.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/scorer/scorer-1?entityType=TRAJECTORY",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(0), "{body}");
    assert_eq!(body["scores"].as_array().unwrap().len(), 0, "{body}");

    // Both filters matching: only score-alpha's row survives.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/scorer/scorer-1?entityId=entity-1&entityType=AGENT&page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(1), "{body}");
    let scores = body["scores"].as_array().expect("scores");
    assert_eq!(scores.len(), 1, "{body}");
    assert_eq!(scores[0]["id"], json!("flt-1"), "{body}");

    // entityId mismatch alone must also empty both count and page.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/scorer/scorer-1?entityId=entity-other",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(0), "{body}");
    assert_eq!(body["scores"].as_array().unwrap().len(), 0, "{body}");
    Ok(())
}

#[tokio::test]
async fn run_route_count_and_page_stay_consistent_under_concurrent_moves()
-> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    insert_score(
        &pool,
        "race-row",
        "run-race-a",
        Some(LOCAL_USER),
        Some(LOCAL_ORG),
        3.0,
        "scorer-race",
        "entity-race",
        None,
        None,
    )
    .await?;

    // Deterministic move: count and page must agree with the row's location.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-a?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(1), "{body}");
    assert_eq!(body["scores"].as_array().unwrap().len(), 1, "{body}");

    sqlx::query(r#"UPDATE scarlett_scorers SET "runId"='run-race-b' WHERE id='race-row'"#)
        .execute(&pool)
        .await?;
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-a?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(0), "{body}");
    assert_eq!(body["scores"].as_array().unwrap().len(), 0, "{body}");
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-b?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(1), "{body}");

    // Concurrent flipping: every read must see one coherent snapshot, never
    // total=1 with zero rows or total=0 with one row.
    let stop = Arc::new(AtomicBool::new(false));
    let updater_stop = stop.clone();
    let updater_pool = pool.clone();
    let updater = tokio::spawn(async move {
        while !updater_stop.load(Ordering::Relaxed) {
            let _ = sqlx::query(r#"UPDATE scarlett_scorers SET "runId" = CASE WHEN "runId"='run-race-a' THEN 'run-race-b' ELSE 'run-race-a' END WHERE id='race-row'"#)
                .execute(&updater_pool)
                .await;
            tokio::task::yield_now().await;
        }
    });

    for iteration in 0..150 {
        let (status, body) = send(
            &router,
            Method::GET,
            "/api/scores/run/run-race-a?page=0&perPage=10",
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "iteration {iteration}: {body}");
        let total = body["pagination"]["total"].as_i64().expect("total");
        let len = body["scores"].as_array().expect("scores").len();
        assert_eq!(
            len as i64, total,
            "inconsistent snapshot at iteration {iteration}: {body}"
        );
        assert_eq!(
            body["pagination"]["hasMore"],
            json!(false),
            "iteration {iteration}: {body}"
        );
    }
    stop.store(true, Ordering::Relaxed);
    updater.await?;

    // After the updater stops, the row lives in exactly one run.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-a?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let total_a = body["pagination"]["total"].as_i64().expect("total a");
    let (status, body_b) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-race-b?page=0&perPage=10",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body_b}");
    let total_b = body_b["pagination"]["total"].as_i64().expect("total b");
    assert_eq!(
        total_a + total_b,
        1,
        "row must live in exactly one run: {body} | {body_b}"
    );
    Ok(())
}

#[tokio::test]
async fn pagination_decodes_and_validates_before_entity_lookup() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _pool) = fixture(&db).await?;

    // Percent-encoded and hexadecimal query values must decode like JavaScript coercion.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/run/run-empty?%70age=+%31+&perPage=0x2",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["page"], json!(1), "{body}");
    assert_eq!(body["pagination"]["perPage"], json!(2), "{body}");
    assert_eq!(body["pagination"]["total"], json!(0), "{body}");

    // Pagination validation must run before the entity lookup, so a bad page
    // yields 400 even for a missing AGENT entity.
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/entity/AGENT/missing-entity?page=bad",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(issue_fields(&body).contains(&"page".to_string()), "{body}");

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/entity/BOGUS/code-agent",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["issues"],
        json!([{
            "field": "entityType",
            "message": "Invalid option: expected one of AGENT|AGENT-CONTROLLER|WORKFLOW|TRAJECTORY|STEP|SCORER|PROCESSOR|EXTERNAL|CUSTOM|agent_signal|agent_run|scorer_run|classifier_evaluation|scorer_step|generic|model_generation|model_step|model_inference|model_chunk|mcp_tool_call|mcp_server_request|processor_run|tool_call|client_tool_call|provider_tool_call|workflow_run|workflow_step|workflow_conditional|workflow_conditional_eval|workflow_parallel|workflow_loop|workflow_sleep|workflow_wait_event|memory_operation|workspace_action|rag_ingestion|rag_embedding|rag_vector_operation|rag_action|graph_action|mapping|skill_resolution|skill_action"
        }])
    );

    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/entity/CUSTOM/custom-id",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(0), "{body}");
    Ok(())
}

#[tokio::test]
async fn encoded_entity_ids_round_trip_and_lists_overlay_trace_fields() -> Result<(), Box<dyn Error>>
{
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = fixture(&db).await?;

    // An entity id containing a slash survives the route when percent-encoded.
    let (status, body) = send(
        &router,
        Method::POST,
        "/api/scores",
        Some(score_body("enc-1", "run-slash", 55.0, "a/b", "EXTERNAL")),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send(
        &router,
        Method::GET,
        "/api/scores/entity/EXTERNAL/a%2Fb",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let scores = body["scores"].as_array().expect("scores");
    assert_eq!(scores.len(), 1, "{body}");
    assert_eq!(scores[0]["id"], json!("enc-1"), "{body}");
    assert_eq!(scores[0]["entityId"], json!("a/b"), "{body}");

    let mut initial = score_body("trace-row", "run-trace", 7.0, "entity-trace", "EXTERNAL");
    initial["score"]["traceId"] = json!("trace-span");
    initial["score"]["spanId"] = json!("original");
    initial["score"]["structuredOutput"] = json!(false);
    let (status, body) = send(&router, Method::POST, "/api/scores", Some(initial.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["score"]["traceId"], json!("trace-span"), "{body}");
    assert_eq!(body["score"]["spanId"], json!("original"), "{body}");
    assert_eq!(body["score"]["structuredOutput"], json!(false), "{body}");

    let (status, body) = send(&router, Method::GET, "/api/scores/run/run-trace", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let scores = body["scores"].as_array().expect("scores");
    assert_eq!(scores.len(), 1, "{body}");
    assert_eq!(scores[0]["traceId"], json!("trace"), "{body}");
    assert_eq!(scores[0]["spanId"], json!("span"), "{body}");

    initial["score"]["structuredOutput"] = json!("false");
    let (status, body) = send(&router, Method::POST, "/api/scores", Some(initial)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(issue_fields(&body), ["structuredOutput"]);

    let retry = score_body("trace-row", "run-trace", 8.0, "entity-trace", "EXTERNAL");
    let (status, body) = send(&router, Method::POST, "/api/scores", Some(retry)).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["score"]["score"], json!(8.0), "{body}");
    let (status, body) = send(&router, Method::GET, "/api/scores/run/run-trace", None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pagination"]["total"], json!(1), "{body}");
    let updated = &body["scores"][0];
    assert_eq!(updated["score"], json!(8.0), "{body}");
    assert!(updated.get("traceId").is_none(), "{body}");
    assert!(updated.get("spanId").is_none(), "{body}");
    Ok(())
}

#[tokio::test]
async fn every_score_selector_and_trace_read_isolated_by_project() -> Result<(), Box<dyn Error>> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = fixture(&db).await?;
    for (id, project_id, value) in [
        ("project-a-score", LOCAL_PROJECT_ID, 1.0),
        ("project-b-score", OTHER_PROJECT_ID, 2.0),
    ] {
        insert_score_in_project(
            &pool,
            id,
            "shared-run",
            Some(LOCAL_USER),
            Some(LOCAL_ORG),
            value,
            "shared-scorer",
            "shared-entity",
            Some("shared-trace"),
            Some("shared-span"),
            project_id,
        )
        .await?;
    }
    for uri in [
        "/api/scores/run/shared-run",
        "/api/scores/scorer/shared-scorer",
        "/api/scores/entity/EXTERNAL/shared-entity",
        "/api/observability/traces/shared-trace/scores",
    ] {
        for (project_id, expected_id) in [
            (LOCAL_PROJECT_ID, "project-a-score"),
            (OTHER_PROJECT_ID, "project-b-score"),
        ] {
            let (status, body) =
                send_for_project(&router, Method::GET, uri, None, project_id).await?;
            assert_eq!(status, StatusCode::OK, "{uri}: {body}");
            assert_eq!(body["pagination"]["total"], json!(1), "{uri}: {body}");
            assert_eq!(body["scores"][0]["id"], json!(expected_id), "{uri}: {body}");
        }
    }
    for score_id in ["project-a-score", "project-b-score", "missing-score"] {
        let (status, body) = send_for_project(
            &router,
            Method::GET,
            &format!("/api/observability/traces/shared-trace/scores/{score_id}"),
            None,
            LOCAL_PROJECT_ID,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{score_id}: {body}");
        if score_id == "project-a-score" {
            assert_eq!(body["score"]["id"], json!(score_id));
        } else {
            assert_eq!(body["score"], Value::Null, "{score_id}: {body}");
        }
    }
    let unchanged: f64 =
        sqlx::query_scalar("SELECT score FROM scarlett_scorers WHERE id='project-b-score'")
            .fetch_one(&pool)
            .await?;
    assert_eq!(unchanged, 2.0);
    Ok(())
}
