use super::agent_knowledge_context::verified_run;
use super::knowledge_binding;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::knowledge_access::{CompiledScopes, KnowledgeRole, ParentAddress};
use scarlett_runtime::pg::memory_api::MemoryScope;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Fixture {
    _db: ReplayDb,
    pool: PgPool,
    project: Uuid,
    other_project: Uuid,
}

async fn fixture() -> TestResult<Fixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    for id in [project, other_project] {
        sqlx::query(
            "INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1,'local','local','knowledge binding',now(),now())",
        )
        .bind(id)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO scarlett_knowledge_instances (org_id,project_id,knowledge_key,id) VALUES ('local',$1,'main',$2)",
        )
        .bind(id.to_string())
        .bind(format!("instance-{id}"))
        .execute(&pool)
        .await?;
    }
    for (key, config) in [
        (
            "org:$orgId",
            json!({"access": [{"principal": "self", "role": "owner"}]}),
        ),
        (
            "team:$orgId:$teamId",
            json!({
                "access": [{"principal": "self", "role": "editor"}],
                "belongsTo": "org:$orgId"
            }),
        ),
        (
            "policy:$orgId",
            json!({"access": [{"principal": "self", "role": "owner"}]}),
        ),
        (
            "resource:$resourceId",
            json!({"access": [{"principal": "self", "role": "owner"}]}),
        ),
        (
            "thread:$threadId",
            json!({"access": [{"principal": "self", "role": "owner"}]}),
        ),
    ] {
        sqlx::query(
            "INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main',$2,$3)",
        )
        .bind(project.to_string())
        .bind(key)
        .bind(config)
        .execute(&pool)
        .await?;
    }
    Ok(Fixture {
        _db: db,
        pool,
        project,
        other_project,
    })
}

fn context(
    fixture: &Fixture,
    agent_id: &str,
) -> scarlett_runtime::knowledge_context::KnowledgeExecutionContext {
    verified_run(&MemoryScope::new("local", fixture.project), agent_id, None)
}

#[tokio::test]
async fn authorized_agent_binds_its_key_and_held_scopes() -> TestResult {
    let fixture = fixture().await?;
    let agent = json!({"knowledge": "main", "scopes": ["team:local:eng"]});
    let bound = knowledge_binding::bind(
        &fixture.pool,
        "local",
        fixture.project,
        &agent,
        context(&fixture, "assistant"),
    )
    .await?;
    assert_eq!(bound.instance_key, "main");
    assert_eq!(bound.run_scopes, vec!["team:local:eng"]);
    assert_eq!(bound.org_id, "local");
    assert_eq!(bound.project_id, fixture.project);
    assert_eq!(bound.scopes["team:$orgId:$teamId"]["belongsTo"], "org:$orgId");
    assert!(bound.scopes.get("org:$orgId").is_some());
    assert!(bound.scopes.get("policy:$orgId").is_some());

    let evaluator = knowledge_binding::evaluator(&bound)?;
    let principals = knowledge_binding::principals(&bound)?;
    assert_eq!(principals, vec!["team:local:eng"]);
    assert_eq!(
        evaluator.role_on(&principals, "team:local:eng", ParentAddress::None),
        Some(KnowledgeRole::Editor)
    );
    assert_eq!(
        evaluator.role_on(&principals, "policy:local", ParentAddress::None),
        None
    );
    assert_eq!(
        evaluator.role_on(&principals, "team:local:other", ParentAddress::None),
        None
    );
    Ok(())
}

#[tokio::test]
async fn an_agent_without_knowledge_is_not_bound() -> TestResult {
    let fixture = fixture().await?;
    let unbound = knowledge_binding::bind(
        &fixture.pool,
        "local",
        fixture.project,
        &json!({"name": "assistant"}),
        context(&fixture, "assistant"),
    )
    .await?;
    assert_eq!(unbound.instance_key, "");
    assert!(unbound.run_scopes.is_empty());
    let error = knowledge_binding::evaluator(&unbound).unwrap_err();
    assert!(error.0.contains("not bound"));
    Ok(())
}

#[tokio::test]
async fn a_bound_agent_without_run_scopes_or_memory_is_denied() -> TestResult {
    let fixture = fixture().await?;
    let bound = knowledge_binding::bind(
        &fixture.pool,
        "local",
        fixture.project,
        &json!({"knowledge": "main"}),
        context(&fixture, "assistant"),
    )
    .await?;
    assert_eq!(bound.instance_key, "main");
    let error = knowledge_binding::principals(&bound).unwrap_err();
    assert_eq!(
        error.0,
        "Knowledge tools need run scopes: declare `scopes` in the agent configuration, or run it with Memory."
    );
    Ok(())
}

#[tokio::test]
async fn a_project_without_the_agents_instance_is_refused() -> TestResult {
    let fixture = fixture().await?;
    let empty = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1,'local','local','knowledge binding',now(),now())",
    )
    .bind(empty)
    .execute(&fixture.pool)
    .await?;
    let error = knowledge_binding::bind(
        &fixture.pool,
        "local",
        empty,
        &json!({"knowledge": "main", "scopes": ["team:local:eng"]}),
        verified_run(&MemoryScope::new("local", empty), "assistant", None),
    )
    .await
    .unwrap_err()
    .into_error();
    assert!(error.0.contains("not found for this project"));
    Ok(())
}

#[tokio::test]
async fn a_binding_tenant_that_disagrees_with_the_run_scope_is_refused() -> TestResult {
    let fixture = fixture().await?;
    let error = knowledge_binding::bind(
        &fixture.pool,
        "local",
        fixture.other_project,
        &json!({"knowledge": "main", "scopes": ["team:local:eng"]}),
        context(&fixture, "assistant"),
    )
    .await
    .unwrap_err();
    assert!(matches!(&error, knowledge_binding::BindingError::Denied(_)));
    assert!(
        error
            .into_error()
            .0
            .contains("does not match the verified run scope")
    );
    let error = knowledge_binding::bind(
        &fixture.pool,
        "other",
        fixture.project,
        &json!({"knowledge": "main", "scopes": ["team:local:eng"]}),
        context(&fixture, "assistant"),
    )
    .await
    .unwrap_err();
    assert!(matches!(&error, knowledge_binding::BindingError::Denied(_)));
    Ok(())
}

#[tokio::test]
async fn another_projects_scopes_do_not_authorize_writes() -> TestResult {
    let fixture = fixture().await?;
    let bound = knowledge_binding::bind(
        &fixture.pool,
        "local",
        fixture.other_project,
        &json!({"knowledge": "main", "scopes": ["team:local:eng"]}),
        verified_run(
            &MemoryScope::new("local", fixture.other_project),
            "assistant",
            None,
        ),
    )
    .await?;
    assert_eq!(bound.instance_key, "main");
    assert!(
        bound
            .scopes
            .as_object()
            .is_some_and(serde_json::Map::is_empty)
    );
    let error = knowledge_binding::principals(&bound).unwrap_err();
    assert!(error.0.contains("does not match a declared scope type"));
    Ok(())
}

#[tokio::test]
async fn a_stored_memory_identity_matches_declared_scope_types() -> TestResult {
    let fixture = fixture().await?;
    let bound = knowledge_binding::bind(
        &fixture.pool,
        "local",
        fixture.project,
        &json!({"knowledge": "main"}),
        verified_run(
            &MemoryScope::new("local", fixture.project),
            "assistant",
            Some(("user-1", "thread-1")),
        ),
    )
    .await?;
    let principals = knowledge_binding::principals(&bound)?;
    assert_eq!(principals, vec!["resource:user-1", "thread:thread-1"]);
    let evaluator = knowledge_binding::evaluator(&bound)?;
    assert_eq!(
        evaluator.role_on(&principals, "resource:user-1", ParentAddress::None),
        Some(KnowledgeRole::Owner)
    );
    Ok(())
}

#[tokio::test]
async fn agent_declarations_override_only_their_own_keys() -> TestResult {
    let fixture = fixture().await?;
    let agent = json!({
        "knowledge": {"knowledge": "main", "scopes": {
            "policy:$orgId": {"access": [{"principal": "self", "role": "contributor"}]}
        }},
        "scopes": ["policy:local"]
    });
    let bound = knowledge_binding::bind(
        &fixture.pool,
        "local",
        fixture.project,
        &agent,
        context(&fixture, "assistant"),
    )
    .await?;
    assert_eq!(
        bound.scopes["policy:$orgId"],
        json!({"access": [{"principal": "self", "role": "contributor"}]})
    );
    assert!(bound.scopes.get("team:$orgId:$teamId").is_some());
    let evaluator = CompiledScopes::compile(&bound.scopes)?;
    let principals = knowledge_binding::principals(&bound)?;
    assert_eq!(
        evaluator.role_on(&principals, "policy:local", ParentAddress::None),
        Some(KnowledgeRole::Contributor)
    );
    Ok(())
}

struct StoredFixture {
    _db: ReplayDb,
    router: Router,
}

async fn stored_fixture() -> TestResult<StoredFixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
    crate::fresh_schema::ensure_public_schema(&mut *storage.pool.acquire().await?).await?;
    super::contract::agent_api::stored_scope::test_support::scope_raw_inserts(&storage.pool)
        .await?;
    sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ('a1000000-0000-4000-8000-000000000011','local','local','knowledge binding',now(),now()) ON CONFLICT (id) DO NOTHING")
        .execute(&storage.pool)
        .await?;
    let router = crate::units::test_app(storage);
    Ok(StoredFixture { _db: db, router })
}

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)> {
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header("x-scarlett-project", "a1000000-0000-4000-8000-000000000011");
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(serde_json::to_vec(&value)?)
        }
        None => Body::empty(),
    };
    let response = router.clone().oneshot(builder.body(body)?).await?;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 16 * 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn stored_agent_create_persists_knowledge_and_scopes() -> TestResult {
    let fixture = stored_fixture().await?;
    let (status, body) = send(
        &fixture.router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id": "knowledge-writer",
            "name": "Knowledge writer",
            "instructions": "Write Knowledge pages",
            "model": {"provider": "openai", "name": "gpt-4o-mini"},
            "knowledge": "main",
            "scopes": ["team:local:eng"]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["knowledge"], json!("main"));
    assert_eq!(body["scopes"], json!(["team:local:eng"]));

    let (status, body) = send(
        &fixture.router,
        Method::GET,
        "/api/stored/agents/knowledge-writer",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["knowledge"], json!("main"));
    assert_eq!(body["scopes"], json!(["team:local:eng"]));
    Ok(())
}

#[tokio::test]
async fn stored_agent_resolve_supplies_the_binding_configuration() -> TestResult {
    let fixture = stored_fixture().await?;
    let (status, body) = send(
        &fixture.router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id": "knowledge-reader",
            "name": "Knowledge reader",
            "instructions": "Read Knowledge pages",
            "model": {"provider": "openai", "name": "gpt-4o-mini"},
            "knowledge": {"knowledge": "main", "scopes": {
                "policy:$orgId": {"access": [{"principal": "self", "role": "viewer"}]}
            }},
            "scopes": ["policy:local"]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    let (status, body) = send(
        &fixture.router,
        Method::GET,
        "/api/stored/agents/knowledge-reader",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["knowledge"]["knowledge"], json!("main"));
    assert_eq!(body["scopes"], json!(["policy:local"]));
    Ok(())
}
