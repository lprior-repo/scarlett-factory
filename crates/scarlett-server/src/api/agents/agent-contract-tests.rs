use std::error::Error;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, StatusCode, header};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::time::timeout;
use tower::ServiceExt as _;

use crate::units::contract::agent_api::stored_scope::{
    PROJECT_REQUIRED, StoredScope, test_support,
};
use uuid::Uuid;

#[path = "agent-operation-tests.rs"]
mod operations;

#[path = "agent-tool-context-tests.rs"]
mod tool_context;

#[tokio::test]
async fn production_router_resolves_only_an_existing_project_in_the_callers_org() -> TestResult {
    let fx = fixture().await?;
    let router = production_router(&fx);
    let local_project = uuid::Uuid::from_u128(11);
    let foreign_project = uuid::Uuid::from_u128(12);
    sqlx::query(
        "INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1, 'local', 'local', 'MA01 production fixture', now(), now()), \
         ($2, 'foreign', 'foreign', 'MA01 foreign fixture', now(), now())",
    )
    .bind(local_project)
    .bind(foreign_project)
    .execute(&fx.pool)
    .await?;
    let (status, body) = send_with_project(
        &router,
        Method::GET,
        "/api/agents",
        None,
        Some(local_project),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.get("code-agent").is_some());

    let (status, body) = send_with_project(&router, Method::GET, "/api/agents", None, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body,
        json!({"error":PROJECT_REQUIRED,"code":"project_required"})
    );

    for project in [uuid::Uuid::nil(), foreign_project] {
        let (status, body) =
            send_with_project(&router, Method::GET, "/api/agents", None, Some(project)).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(
            body,
            json!({"error":"Project not found.","code":"project_not_found"})
        );
    }

    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri("/api/agents")
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", "not-a-uuid")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let (status, body) = send_with_project(
        &router,
        Method::GET,
        "/api/agents/providers",
        None,
        Some(local_project),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) =
        send_with_project(&router, Method::GET, "/api/agents/providers", None, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    Ok(())
}

const LIGHT_PATH: &str = "/api/agents/list/light";

struct Fixture {
    pool: sqlx::PgPool,
    url: String,
    _db: ReplayDb,
}

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

async fn fixture() -> TestResult<Fixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let url = db.url();
    let storage = crate::units::agent_controller::test_support::storage_at(&url);
    let pool = storage.pool.clone();
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1, $2, 'local', 'Agent fixture', now(), now())")
        .bind(test_support::PROJECT)
        .bind(test_support::ORG)
        .execute(&pool)
        .await?;
    test_support::scope_raw_inserts(&pool).await?;
    Ok(Fixture { pool, url, _db: db })
}

fn router(fx: &Fixture) -> Router {
    router_as(fx, test_support::scope())
}

fn production_router(fx: &Fixture) -> Router {
    unscoped_router(fx)
}

fn router_as(fx: &Fixture, scope: StoredScope) -> Router {
    let principal = crate::units::contract::ApiPrincipal::new(
        scope.org_id(),
        scope.user_id(),
        vec![scope.project_id()],
        Some(scope.project_id()),
        crate::units::contract::PrincipalKind::Local,
    );
    let project = crate::units::contract::ProjectScope::new(scope.org_id(), scope.project_id());
    unscoped_router(fx)
        .layer(axum::Extension(scope))
        .layer(axum::Extension(project))
        .layer(axum::Extension(principal))
}

fn unscoped_router(fx: &Fixture) -> Router {
    let storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    let runtime = crate::units::DispatchRuntime::new(
        storage.pool.clone(),
        tokio::sync::watch::channel(false).1,
    );
    crate::units::router(
        storage,
        Arc::default(),
        Arc::new(tokio::sync::Notify::new()),
        crate::units::Original::Disabled,
        runtime,
    )
}

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    send_with_project(router, method, path, body, None).await
}

async fn send_with_project(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
    project: Option<uuid::Uuid>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost");
    if let Some(project) = project {
        builder = builder.header("x-scarlett-project", project.to_string());
    }
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value)?)
        }
        None => Body::empty(),
    };
    let request = builder.body(body)?;
    let response = timeout(Duration::from_secs(30), router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).map_err(|error| {
            format!(
                "{path} ({status}): {error}; {}",
                String::from_utf8_lossy(&bytes[..bytes.len().min(512)])
            )
        })?
    };
    Ok((status, body))
}

async fn create(router: &Router, id: &str, name: &str, auto_publish: bool) -> TestResult<Value> {
    let (status, body) = send(
        router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":id,
            "name":name,
            "description":"Writes release notes",
            "instructions":"Write release notes",
            "metadata":{"team":"release"},
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "autoPublish":auto_publish
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(body)
}

#[tokio::test]
async fn stored_agent_detail_lists_only_its_attached_workflow() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":"workflow-reader",
            "name":"Workflow reader",
            "instructions":"Review the input",
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "workflows":{"review":{"id":"code-agent-input-processor"}},
            "autoPublish":true
        })),
    ).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, detail) = send(&router, Method::GET, "/api/agents/workflow-reader", None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    let workflows = detail["workflows"].as_object().ok_or("workflow descriptors missing")?;
    assert_eq!(workflows.len(), 1, "{detail}");
    assert_eq!(workflows["review"]["name"], "code-agent-input-processor");
    assert!(workflows["review"]["steps"].as_object().is_some_and(|steps| !steps.is_empty()));
    assert!(!workflows.contains_key("code-agent-output-processor"));
    Ok(())
}

#[tokio::test]
async fn partial_list_omits_tool_schemas_and_validates_query() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    let (status, full) = send(&router, Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK, "{full}");
    let full_tool = full["code-agent"]["tools"]
        .as_object()
        .and_then(|tools| tools.values().next())
        .ok_or("built-in tool missing")?;
    assert!(full_tool.get("inputSchema").is_some());

    let (status, partial) = send(&router, Method::GET, "/api/agents?partial=true", None).await?;
    assert_eq!(status, StatusCode::OK, "{partial}");
    for (id, agent) in partial.as_object().ok_or("agent list must be an object")? {
        for (tool_id, tool) in agent["tools"]
            .as_object()
            .ok_or_else(|| format!("{id} tools must be an object"))?
        {
            for field in ["inputSchema", "outputSchema", "requestContextSchema"] {
                assert!(tool.get(field).is_none(), "{id}/{tool_id}: {field}: {tool}");
            }
        }
    }
    assert_eq!(partial["code-agent"]["name"], full["code-agent"]["name"]);

    let (status, invalid) = send(&router, Method::GET, "/api/agents?partial[]=x", None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(
        invalid,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"partial","message":"Invalid input: expected string, received array"}]
        })
    );
    Ok(())
}

#[tokio::test]
async fn light_list_uses_exact_fields_latest_versions_and_visible_rows() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    create(&router, "agents-light-kit", "Kit", false).await?;
    let (status, changed) = send(
        &router,
        Method::PATCH,
        "/api/stored/agents/agents-light-kit",
        Some(json!({"name":"Kit2"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{changed}");

    sqlx::raw_sql(
        r#"INSERT INTO scarlett_agents (id,status,"activeVersionId","authorId",visibility,metadata,"createdAt","updatedAt") VALUES
        ('agents-light-foreign','published','agents-light-foreign-v1','another-user','private',null,now(),now()),
        ('agents-light-public','published','agents-light-public-v1','another-user','public',null,now(),now()),
        ('agents-light-legacy','published','agents-light-legacy-v1',null,'private',null,now(),now()),
        ('agents-light-foreign-draft','draft',null,'another-user','public',null,now(),now()),
        ('agents-light-archived','archived','agents-light-archived-v1','another-user','public',null,now(),now()),
        ('agents-light-empty','published','agents-light-empty-v1','local','private',null,now(),now());
        INSERT INTO scarlett_agent_versions (id,"agentId","versionNumber",name,instructions,model,"createdAt") VALUES
        ('agents-light-foreign-v1','agents-light-foreign',1,'Foreign','x','{}',now()),
        ('agents-light-public-v1','agents-light-public',1,'Public','x','{}',now()),
        ('agents-light-public-v2','agents-light-public',2,'Unpublished edit','x','{}',now()),
        ('agents-light-foreign-draft-v1','agents-light-foreign-draft',1,'Foreign draft','x','{}',now()),
        ('agents-light-archived-v1','agents-light-archived',1,'Archived','x','{}',now()),
        ('agents-light-legacy-v1','agents-light-legacy',1,'Legacy','x','{}',now()),
        ('agents-light-empty-v1','agents-light-empty',1,'','x','{}',now());"#,
    )
    .execute(&fx.pool)
    .await?;

    let (status, light) = send(&router, Method::GET, LIGHT_PATH, None).await?;
    assert_eq!(status, StatusCode::OK, "{light}");
    assert_eq!(
        light["agents-light-kit"],
        json!({
            "id":"agents-light-kit",
            "name":"Kit2",
            "description":"Writes release notes",
            "metadata":{"team":"release"}
        })
    );
    assert_eq!(
        light["code-agent"].as_object().map(|entry| {
            entry
                .keys()
                .map(String::as_str)
                .collect::<std::collections::BTreeSet<_>>()
        }),
        Some(["description", "id", "name"].into_iter().collect())
    );
    assert_eq!(light["agents-light-public"]["name"], "Public");
    assert_eq!(light["agents-light-legacy"]["name"], "Legacy");
    for hidden in [
        "agents-light-foreign",
        "agents-light-foreign-draft",
        "agents-light-archived",
        "agents-light-empty",
    ] {
        assert!(light.get(hidden).is_none(), "{hidden}");
    }

    let (status, full) = send(&router, Method::GET, "/api/agents", None).await?;
    assert_eq!(status, StatusCode::OK, "{full}");
    assert_eq!(full["agents-light-kit"]["name"], "Kit2");
    assert_eq!(full["agents-light-public"]["name"], "Public");
    assert!(full["agents-light-public"].get("editor").is_none());
    assert_eq!(full["agents-light-legacy"]["name"], "Legacy");
    for hidden in [
        "agents-light-foreign",
        "agents-light-foreign-draft",
        "agents-light-archived",
    ] {
        assert!(full.get(hidden).is_none(), "{hidden}");
        let (status, _) =
            send(&router, Method::GET, &format!("/api/agents/{hidden}"), None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    }
    for opened in ["agents-light-public", "agents-light-legacy"] {
        let (status, detail) =
            send(&router, Method::GET, &format!("/api/agents/{opened}"), None).await?;
        assert_eq!(status, StatusCode::OK, "{detail}");
        assert_eq!(detail["name"], full[opened]["name"]);
    }
    Ok(())
}

#[tokio::test]
async fn generate_and_stream_refuse_a_thread_owned_by_another_project() -> TestResult {
    let fx = fixture().await?;
    let other_project = Uuid::from_u128(0x0340_0000_0000_4000_8000_0000_0000_0002);
    let foreign = StoredScope::new(
        test_support::ORG,
        other_project,
        crate::units::request_auth::LOCAL_USER_ID,
    );
    let thread = "agents-foreign-thread";
    let resource = "agents-shared-resource";
    let foreign_scope =
        scarlett_runtime::pg::memory_api::MemoryScope::new(foreign.org_id(), foreign.project_id());
    assert!(
        scarlett_runtime::pg::memory_api::ensure_thread(
            &fx.pool,
            &foreign_scope,
            thread,
            resource,
        )
        .await?
    );
    let own = router(&fx);
    let other = router_as(&fx, foreign);
    for route in ["generate", "stream"] {
        let body = json!({
            "messages":[{"role":"user","content":"must not run"}],
            "model":"openai/gpt-4o-mini",
            "activeTools":[],
            "runId":format!("agents-foreign-{route}"),
            "memory":{"thread":thread,"resource":resource}
        });
        let (status, answer) = send(
            &other,
            Method::POST,
            &format!("/api/agents/code-agent/{route}"),
            Some(body.clone()),
        )
        .await?;
        assert_eq!(
            (status, answer),
            (StatusCode::NOT_FOUND, json!({"error":"Session not found"})),
            "{route}"
        );
        let (status, answer) = send(
            &own,
            Method::POST,
            &format!("/api/agents/code-agent/{route}"),
            Some(body),
        )
        .await?;
        assert_eq!(
            (status, answer),
            (StatusCode::NOT_FOUND, json!({"error":"Session not found"})),
            "{route} must not claim the foreign thread id"
        );
    }
    let messages: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_messages WHERE thread_id = $1")
            .bind(thread)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(messages, 0, "a refused run must not save a turn");
    Ok(())
}

#[tokio::test]
async fn light_list_route_order_preserves_agent_detail() -> TestResult {
    let fx = fixture().await?;
    let router = router(&fx);
    create(&router, "light", "Light detail", true).await?;
    let (status, detail) = send(&router, Method::GET, "/api/agents/light", None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(detail["name"], "Light detail");

    let (status, light) = send(&router, Method::GET, LIGHT_PATH, None).await?;
    assert_eq!(status, StatusCode::OK, "{light}");
    assert_eq!(light["light"]["name"], "Light detail");
    assert!(light["light"].get("instructions").is_none());
    Ok(())
}
