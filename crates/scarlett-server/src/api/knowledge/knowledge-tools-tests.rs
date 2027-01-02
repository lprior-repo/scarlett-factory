use super::agent_knowledge_context::verified_run;
use super::knowledge_binding;
use super::factory_knowledge_tools;
use axum::{Router, body::Body, http::Request as AxumRequest};
use http_body_util::BodyExt;
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::pg::memory_api::MemoryScope;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

struct Fixture {
    _db: ReplayDb,
    pool: PgPool,
    project: Uuid,
    other_project: Uuid,
    router: Router,
}

async fn fixture() -> TestResult<Fixture> {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    for id in [project, other_project] {
        sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1,'local','local','knowledge tools',now(),now())")
            .bind(id).execute(&pool).await?;
        sqlx::query("INSERT INTO scarlett_knowledge_instances (org_id,project_id,knowledge_key,id) VALUES ('local',$1,'main',$2)")
            .bind(id.to_string()).bind(format!("instance-{id}")).execute(&pool).await?;
        sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main','org:$orgId', $2)")
            .bind(id.to_string()).bind(json!({"access": [{"principal": "self", "role": "owner"}]})).execute(&pool).await?;
        sqlx::query("INSERT INTO scarlett_knowledge_scope_declarations (org_id,project_id,instance_key,declaration_key,config) VALUES ('local',$1,'main','team:$orgId:$teamId', $2)")
            .bind(id.to_string()).bind(json!({"access": [{"principal": "self", "role": "editor"}, {"principal": "org:$orgId", "role": "viewer"}], "belongsTo": "org:$orgId"})).execute(&pool).await?;
    }
    let router = super::test_app(super::agent_controller::test_support::storage_at(&db.url()));
    Ok(Fixture { _db: db, pool, project, other_project, router })
}

async fn bound(fx: &Fixture, project: Uuid, scopes: &[&str]) -> TestResult<scarlett_runtime::knowledge_context::KnowledgeExecutionContext> {
    let agent = json!({"knowledge": "main", "scopes": scopes.iter().map(|s| json!(s)).collect::<Vec<_>>()});
    Ok(knowledge_binding::bind(&fx.pool, "local", project, &agent, verified_run(&MemoryScope::new("local", project), "assistant", None)).await?)
}

async fn get(fx: &Fixture, uri: &str) -> TestResult<(u16, Value)> {
    let request = AxumRequest::builder().uri(uri).header("Host", "localhost").header("Origin", "http://localhost")
        .header("X-Scarlett-Project", fx.project.to_string()).body(Body::empty())?;
    let response = fx.router.clone().oneshot(request).await?;
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
}

async fn count(fx: &Fixture, sql: &str) -> TestResult<i64> {
    Ok(sqlx::query(sql).bind(fx.project.to_string()).fetch_one(&fx.pool).await?.try_get::<i64, _>("count")?)
}

#[tokio::test]
async fn create_then_read_through_real_read_route() -> TestResult {
    let fx = fixture().await?;
    let ctx = bound(&fx, fx.project, &["team:local:eng"]).await?;
    let created = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"Refunds","body":"Refund policy."})).await?;
    let id = created["page"]["id"].as_str().ok_or("missing id")?.to_owned();
    let (status, body) = get(&fx, &format!("/api/knowledge/main/pages/{id}")).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["page"]["name"], "Refunds");
    assert_eq!(body["page"]["body"], "Refund policy.");
    assert_eq!(count(&fx, "SELECT count(*) AS count FROM scarlett_knowledge_activity WHERE project_id=$1").await?, 2);
    Ok(())
}

#[tokio::test]
async fn conflicting_edits_second_loses() -> TestResult {
    let fx = fixture().await?;
    let ctx = bound(&fx, fx.project, &["team:local:eng"]).await?;
    let created = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"Doc","body":"v1"})).await?;
    let id = created["page"]["id"].as_str().unwrap().to_owned();
    let first = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","page":id,"body":"v2","expectedVersion":1})).await;
    assert!(first.is_ok(), "{first:?}");
    let second = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","page":id,"body":"v3","expectedVersion":1})).await;
    assert!(second.is_err());
    assert!(second.unwrap_err().0.contains("version conflict"));
    let (status, body) = get(&fx, &format!("/api/knowledge/main/pages/{id}")).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["page"]["body"], "v2");
    Ok(())
}

#[tokio::test]
async fn move_and_merge_keep_notes_and_links() -> TestResult {
    let fx = fixture().await?;
    let ctx = bound(&fx, fx.project, &["team:local:eng"]).await?;
    let a = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"Alpha","body":"See [[beta]]."})).await?;
    let b = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"Beta"})).await?;
    let aid = a["page"]["id"].as_str().unwrap().to_owned();
    let bid = b["page"]["id"].as_str().unwrap().to_owned();
    let moved = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"move","page":aid,"parent":bid,"expectedVersion":1})).await?;
    assert_eq!(moved["page"]["parentId"], bid);
    factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_note", &json!({"op":"add","page":aid,"text":"keep me"})).await?;
    let merged = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"merge","page":aid,"into":bid,"expectedVersion":2})).await?;
    assert_eq!(merged["merged"], aid);
    let notes: i64 = sqlx::query("SELECT count(*) AS count FROM scarlett_knowledge_notes WHERE project_id=$1 AND page_id=$2").bind(fx.project.to_string()).bind(&bid).fetch_one(&fx.pool).await?.try_get("count")?;
    assert_eq!(notes, 1);
    let (status, _) = get(&fx, &format!("/api/knowledge/main/pages/{aid}")).await?;
    assert_eq!(status, 404);
    Ok(())
}

#[tokio::test]
async fn foreign_project_and_unheld_scope_are_refused() -> TestResult {
    let fx = fixture().await?;
    let ctx = bound(&fx, fx.project, &["team:local:eng"]).await?;
    let created = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"Mine"})).await?;
    let id = created["page"]["id"].as_str().unwrap().to_owned();
    let other = bound(&fx, fx.other_project, &["team:local:eng"]).await?;
    assert!(factory_knowledge_tools::execute(&fx.pool, &other, "knowledge_page", &json!({"op":"write","page":id,"body":"hijack","expectedVersion":1})).await.is_err());
    // No held scope at all: fail closed, nothing created.
    let outsider = bound(&fx, fx.project, &["team:local:other"]).await?;
    assert!(factory_knowledge_tools::execute(&fx.pool, &outsider, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"Nope"})).await.is_err());
    assert_eq!(count(&fx, "SELECT count(*) AS count FROM scarlett_knowledge_pages WHERE project_id=$1 AND name='Nope'").await?, 0);
    Ok(())
}

#[tokio::test]
async fn sequence_and_pin_round_trip() -> TestResult {
    let fx = fixture().await?;
    let ctx = bound(&fx, fx.project, &["team:local:eng"]).await?;
    let created = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"Timeline","sequence":{"orderBy":"timeline"}})).await?;
    let id = created["page"]["id"].as_str().unwrap().to_owned();
    let item = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_sequence", &json!({"op":"append","sequence":id,"title":"Launch","externalId":"e1"})).await?;
    assert_eq!(item["item"]["externalId"], "e1");
    let pinned = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_pin", &json!({"op":"pin","page":id,"audience":["team:local:eng"]})).await?;
    assert_eq!(pinned["pinned"], true);
    let (status, body) = get(&fx, &format!("/api/knowledge/main/pages/{id}/sequence")).await?;
    assert_eq!(status, 200, "{body}");
    Ok(())
}

async fn bound_viewer(fx: &Fixture, project: Uuid) -> TestResult<scarlett_runtime::knowledge_context::KnowledgeExecutionContext> {
    let agent = json!({"knowledge": {"key": "main", "scopes": {"team:$orgId:$teamId": {"access": [{"principal": "self", "role": "viewer"}], "belongsTo": "org:$orgId"}}}, "scopes": ["team:local:eng"]});
    Ok(knowledge_binding::bind(&fx.pool, "local", project, &agent, verified_run(&MemoryScope::new("local", project), "assistant", None)).await?)
}

#[tokio::test]
async fn range_edit_replaces_only_selected_lines() -> TestResult {
    let fx = fixture().await?;
    let ctx = bound(&fx, fx.project, &["team:local:eng"]).await?;
    let created = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"Lines","body":"one\ntwo\nthree\nfour"})).await?;
    let id = created["page"]["id"].as_str().ok_or("missing id")?.to_owned();
    let edited = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","page":id,"body":"TWO","range":{"start":2,"end":2},"expectedVersion":1})).await?;
    assert_eq!(edited["page"]["body"], "one\nTWO\nthree\nfour");
    let bad = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","page":id,"body":"X","range":{"start":1,"end":99},"expectedVersion":2})).await;
    assert!(bad.is_err());
    Ok(())
}

#[tokio::test]
async fn sequence_append_places_by_timeline_and_position() -> TestResult {
    let fx = fixture().await?;
    let ctx = bound(&fx, fx.project, &["team:local:eng"]).await?;
    let timeline = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"T","sequence":{"orderBy":"timeline"}})).await?;
    let tid = timeline["page"]["id"].as_str().ok_or("missing id")?.to_owned();
    factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_sequence", &json!({"op":"append","sequence":tid,"title":"later","occurredAt":"2027-01-02T00:00:00Z","position":"zzz"})).await?;
    let first: Option<String> = sqlx::query_scalar("SELECT position FROM scarlett_knowledge_sequence_items WHERE org_id='local' AND project_id=$1 AND sequence_id=$2 ORDER BY occurred_at ASC LIMIT 1").bind(fx.project.to_string()).bind(&tid).fetch_one(&fx.pool).await?;
    assert_eq!(first, None);
    let placed = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_sequence", &json!({"op":"append","sequence":tid,"title":"earlier","occurredAt":"2027-01-01T00:00:00Z"})).await?;
    let pid = placed["item"]["id"].as_str().ok_or("missing item")?.to_owned();
    let pos: Option<String> = sqlx::query_scalar("SELECT position FROM scarlett_knowledge_sequence_items WHERE org_id='local' AND project_id=$1 AND id=$2").bind(fx.project.to_string()).bind(&pid).fetch_one(&fx.pool).await?;
    assert_eq!(pos, None);
    let ordered: Vec<String> = sqlx::query_scalar("SELECT title FROM scarlett_knowledge_sequence_items WHERE org_id='local' AND project_id=$1 AND sequence_id=$2 ORDER BY occurred_at ASC").bind(fx.project.to_string()).bind(&tid).fetch_all(&fx.pool).await?;
    assert_eq!(ordered, ["earlier", "later"]);
    let pos_seq = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"P","sequence":{"orderBy":"position"}})).await?;
    let sid = pos_seq["page"]["id"].as_str().ok_or("missing id")?.to_owned();
    factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_sequence", &json!({"op":"append","sequence":sid,"title":"first","position":"10"})).await?;
    let second = factory_knowledge_tools::execute(&fx.pool, &ctx, "knowledge_sequence", &json!({"op":"append","sequence":sid,"title":"second"})).await?;
    let sid2 = second["item"]["id"].as_str().ok_or("missing item")?.to_owned();
    let second_pos: String = sqlx::query_scalar("SELECT position FROM scarlett_knowledge_sequence_items WHERE org_id='local' AND project_id=$1 AND id=$2").bind(fx.project.to_string()).bind(&sid2).fetch_one(&fx.pool).await?;
    assert!(second_pos.as_str() > "10", "appended position {second_pos} must follow 10");
    Ok(())
}

#[tokio::test]
async fn viewer_cannot_write_page() -> TestResult {
    let fx = fixture().await?;
    let editor = bound(&fx, fx.project, &["team:local:eng"]).await?;
    let created = factory_knowledge_tools::execute(&fx.pool, &editor, "knowledge_page", &json!({"op":"write","scope":"team:local:eng","name":"Guarded","body":"orig"})).await?;
    let id = created["page"]["id"].as_str().ok_or("missing id")?.to_owned();
    let viewer = bound_viewer(&fx, fx.project).await?;
    let denied = factory_knowledge_tools::execute(&fx.pool, &viewer, "knowledge_page", &json!({"op":"write","page":id,"body":"hijacked","expectedVersion":1})).await;
    assert!(denied.is_err(), "viewer write must fail: {denied:?}");
    let (status, body) = get(&fx, &format!("/api/knowledge/main/pages/{id}")).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["page"]["body"], "orig");
    Ok(())
}
