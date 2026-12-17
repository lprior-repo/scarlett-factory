use std::{error::Error, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Method, Request, StatusCode, header},
};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    sync::{Notify, watch},
    time::timeout,
};
use tower::ServiceExt as _;

const CONVERSATIONS: &str = "/api/v1/conversations";
const ITEM: &str = "/api/v1/conversations/parity-conversation";
const ITEMS: &str = "/api/v1/conversations/parity-conversation/items";
const LIMIT: Duration = Duration::from_secs(10);

type TestResult<T> = Result<T, Box<dyn Error>>;

struct Fixture {
    db: ReplayDb,
    pool: PgPool,
}

impl Fixture {
    async fn start() -> TestResult<Self> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPool::connect(&db.url()).await?;
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        Ok(Self { db, pool })
    }

    fn router(&self) -> Router {
        let storage = crate::units::factory_mastra_api_agent_controller::test_support::storage_at(
            &self.db.url(),
        );
        let (_shutdown, shutdown) = watch::channel(false);
        let dispatch = crate::units::DispatchRuntime::new(storage.pool.clone(), shutdown);
        crate::units::router(
            storage,
            Arc::default(),
            Arc::new(Notify::new()),
            crate::units::Original::Disabled,
            dispatch,
        )
    }
}

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    body: Value,
    origin: Option<&str>,
) -> TestResult<(StatusCode, Value)> {
    send_raw(router, method, path, Body::from(body.to_string()), origin).await
}

async fn send_raw(
    router: &Router,
    method: Method,
    path: &str,
    body: Body,
    origin: Option<&str>,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost");
    let request = match origin {
        Some(origin) => request.header(header::ORIGIN, origin),
        None => request,
    };
    let request = request
        .header(header::CONTENT_TYPE, "application/json")
        .body(body)?;
    let response = timeout(LIMIT, router.clone().oneshot(request)).await??;
    let status = response.status();
    let raw = timeout(LIMIT, to_bytes(response.into_body(), 128 * 1024)).await??;
    let value = serde_json::from_slice(&raw).map_err(|err| {
        format!(
            "{status} at {path}: {err}: {}",
            String::from_utf8_lossy(&raw)
        )
    })?;
    Ok((status, value))
}

async fn create(
    router: &Router,
    id: &str,
    resource: &str,
    title: &str,
) -> TestResult<(StatusCode, Value)> {
    send(router, Method::POST, CONVERSATIONS, json!({"agent_id":"code-agent", "conversation_id":id, "resource_id":resource, "title":title, "metadata":{"batch":4}}), None).await
}

async fn append(
    pool: &PgPool,
    id: &str,
    thread: &str,
    resource: &str,
    role: &str,
    sec: &str,
    parts: Value,
) -> TestResult<()> {
    sqlx::query("INSERT INTO mastra_messages (id,thread_id,content,role,type,\"createdAt\",\"createdAtZ\",\"resourceId\") VALUES ($1,$2,$3,$4,'v2',$5::text::timestamp,$5::text::timestamp AT TIME ZONE 'UTC',$6)")
        .bind(id).bind(thread).bind(json!({"format":2,"parts":parts}).to_string()).bind(role)
        .bind(format!("2026-12-16 10:00:{sec}")).bind(resource).execute(pool).await?;
    Ok(())
}

async fn seed_items(pool: &PgPool) -> TestResult<()> {
    let thread = "parity-conversation";
    let resource = "resource-not-local";
    append(
        pool,
        "item-answer",
        thread,
        resource,
        "assistant",
        "03",
        json!([{"type":"text","text":"Done"}]),
    )
    .await?;
    append(pool, "item-tool", thread, resource, "tool", "02", json!([{"type":"tool-invocation","toolInvocation":{"toolCallId":"lookup-1","toolName":"lookup","result":{"answer":42}}}])).await?;
    append(pool, "item-call", thread, resource, "assistant", "01", json!([{"type":"tool-invocation","toolInvocation":{"toolCallId":"lookup-1","toolName":"lookup","args":{"q":"needle"},"result":"stale inline echo"}}])).await?;
    append(
        pool,
        "item-prompt",
        thread,
        resource,
        "user",
        "00",
        json!([{"type":"text","text":"Find "},{"type":"text","text":"needle"}]),
    )
    .await
}

#[tokio::test]
async fn conversation_items_serialize_tool_numbers_like_the_original_client() -> TestResult<()> {
    let fixture = Fixture::start().await?;
    let router = fixture.router();
    let (status, created) = create(&router, "parity-conversation", "local", "Tool history").await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    append(&fixture.pool, "call", "parity-conversation", "local", "assistant", "01", json!([
        {"type":"tool-invocation","toolInvocation":{"toolCallId":"saved-call","toolName":"lookup","args":{"n":9007199254740993_u64,"large":1e21,"small":1e-7},"result":{"two":2.0}}}
    ])).await?;
    let (status, read) = send(&router, Method::GET, ITEMS, Value::Null, None).await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(
        read["data"],
        json!([
            {"id":"saved-call","type":"function_call","call_id":"saved-call","name":"lookup","arguments":"{\"n\":9007199254740992,\"large\":1e+21,\"small\":1e-7}","status":"completed"},
            {"id":"saved-call:output","type":"function_call_output","call_id":"saved-call","output":"{\"two\":2}"}
        ])
    );
    Ok(())
}

#[tokio::test]
async fn history_and_tool_results_survive_a_new_router_and_delete_only_its_conversation()
-> TestResult<()> {
    // Given a conversation using a resource unrelated to the local HTTP principal.
    let fixture = Fixture::start().await?;
    let first = fixture.router();
    let (status, created) =
        create(&first, "parity-conversation", "resource-not-local", "First").await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], "parity-conversation");
    assert_eq!(created["object"], "conversation");
    assert_eq!(created["thread"]["resourceId"], "resource-not-local");
    assert_eq!(created["thread"]["metadata"], json!({"batch":4}));
    let (status, empty) = send(&first, Method::GET, ITEMS, Value::Null, None).await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(
        empty,
        json!({"object":"list","data":[],"first_id":null,"last_id":null,"has_more":false})
    );
    assert_eq!(
        create(&first, "control", "control-resource", "Independent")
            .await?
            .0,
        StatusCode::OK
    );
    append(
        &fixture.pool,
        "control-1",
        "control",
        "control-resource",
        "user",
        "00",
        json!([{"type":"text","text":"Keep"}]),
    )
    .await?;
    seed_items(&fixture.pool).await?;
    drop(first);

    // When a fresh router reads the same durable records.
    let router = fixture.router();
    let (status, read) = send(&router, Method::GET, ITEM, Value::Null, None).await?;
    assert_eq!(status, StatusCode::OK, "{read}");
    assert_eq!(read, created);
    let (status, items) = send(&router, Method::GET, ITEMS, Value::Null, None).await?;

    // Then stored tool results suppress inline echoes, and IDs belong to mapped items.
    assert_eq!(status, StatusCode::OK, "{items}");
    assert_eq!(
        items,
        json!({"object":"list","first_id":"item-prompt","last_id":"item-answer","has_more":false,"data":[
            {"type":"message","id":"item-prompt","role":"user","status":"completed","content":[{"type":"input_text","text":"Find needle"}]},
            {"type":"function_call","id":"lookup-1","call_id":"lookup-1","name":"lookup","arguments":"{\"q\":\"needle\"}","status":"completed"},
            {"type":"function_call_output","id":"lookup-1:output","call_id":"lookup-1","output":"{\"answer\":42}"},
            {"type":"message","id":"item-answer","role":"assistant","status":"completed","content":[{"type":"output_text","text":"Done","annotations":[],"logprobs":[]}]}
        ]})
    );
    let (status, deleted) = send(&router, Method::DELETE, ITEM, Value::Null, None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(
        deleted,
        json!({"id":"parity-conversation","object":"conversation.deleted","deleted":true})
    );
    for (method, path) in [
        (Method::GET, ITEM),
        (Method::GET, ITEMS),
        (Method::DELETE, ITEM),
    ] {
        let (status, body) = send(&router, method, path, Value::Null, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(
            body,
            json!({"error":"Conversation parity-conversation was not found"})
        );
    }
    let remaining = sqlx::query_scalar::<_, String>("SELECT id FROM mastra_messages ORDER BY id")
        .fetch_all(&fixture.pool)
        .await?;
    assert_eq!(remaining, vec!["control-1"]);
    Ok(())
}

#[tokio::test]
async fn same_resource_upsert_keeps_creation_time_and_foreign_resource_cannot_transfer()
-> TestResult<()> {
    let fixture = Fixture::start().await?;
    let router = fixture.router();
    let (status, first) = create(&router, "parity-conversation", "one", "Original").await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let (status, second) = create(&router, "parity-conversation", "one", "Renamed").await?;
    assert_eq!(status, StatusCode::OK, "{second}");
    assert_eq!(second["thread"]["title"], "Renamed");
    assert_eq!(second["thread"]["createdAt"], first["thread"]["createdAt"]);
    assert!(
        second["thread"]["createdAt"]
            .as_str()
            .is_some_and(|v| v.ends_with('Z'))
    );
    let (status, denied) =
        create(&router, "parity-conversation", "two", "Illegal transfer").await?;
    assert!(!status.is_success(), "{denied}");
    let (status, stored) = send(&router, Method::GET, ITEM, Value::Null, None).await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["thread"]["resourceId"], "one");
    assert_eq!(stored["thread"]["title"], "Renamed");
    Ok(())
}

#[tokio::test]
async fn generated_conversation_uses_its_id_as_resource_and_refusals_do_not_write() -> TestResult<()>
{
    let fixture = Fixture::start().await?;
    let router = fixture.router();
    let (status, generated) = send(
        &router,
        Method::POST,
        CONVERSATIONS,
        json!({"agent_id":"code-agent"}),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{generated}");
    let id = generated["id"].as_str().ok_or("missing generated id")?;
    assert!(uuid::Uuid::parse_str(id).is_ok());
    assert_eq!(generated["thread"]["resourceId"], id);
    for (agent, expected) in [
        ("does-not-exist", StatusCode::NOT_FOUND),
        ("workflow-builder", StatusCode::BAD_REQUEST),
    ] {
        let (status, body) = send(
            &router,
            Method::POST,
            CONVERSATIONS,
            json!({"agent_id":agent,"conversation_id":"denied"}),
            None,
        )
        .await?;
        assert_eq!(status, expected, "{body}");
    }
    let (status, body) = send(
        &router,
        Method::POST,
        CONVERSATIONS,
        json!({"agent_id":"code-agent","conversation_id":"denied"}),
        Some("https://foreign.invalid"),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");
    assert_eq!(body, json!({"error":"unauthorized"}));
    let ids = sqlx::query_scalar::<_, String>("SELECT id FROM mastra_threads ORDER BY id")
        .fetch_all(&fixture.pool)
        .await?;
    assert_eq!(ids, vec![id]);
    Ok(())
}

#[tokio::test]
async fn stored_draft_is_not_a_runnable_conversation_agent() -> TestResult<()> {
    let fixture = Fixture::start().await?;
    sqlx::query(
        r#"INSERT INTO mastra_agents (id,status,"authorId",visibility,"createdAt","updatedAt")
                   VALUES ('foreign-draft','draft','someone-else','private',now(),now())"#,
    )
    .execute(&fixture.pool)
    .await?;
    let (status, body) = send(
        &fixture.router(),
        Method::POST,
        CONVERSATIONS,
        json!({"agent_id":"foreign-draft","conversation_id":"must-not-create"}),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(
        body,
        json!({"error":"Agent with id foreign-draft not found"})
    );
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM mastra_threads)")
        .fetch_one(&fixture.pool)
        .await?;
    assert!(!exists);
    Ok(())
}

#[tokio::test]
async fn conversation_path_parameter_round_trips_reserved_characters_and_empty_id_is_generated()
-> TestResult<()> {
    let fixture = Fixture::start().await?;
    let router = fixture.router();
    let id = "ticket/50%";
    let (status, created) = create(&router, id, "bound", "Encoded").await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, found) = send(
        &router,
        Method::GET,
        "/api/v1/conversations/ticket%2F50%25",
        Value::Null,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["id"], id);
    let (status, generated) = send(
        &router,
        Method::POST,
        CONVERSATIONS,
        json!({"agent_id":"code-agent","conversation_id":""}),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{generated}");
    let generated_id = generated["id"].as_str().ok_or("missing generated id")?;
    assert!(uuid::Uuid::parse_str(generated_id).is_ok(), "{generated}");
    assert_eq!(generated["thread"]["resourceId"], "");
    Ok(())
}

#[tokio::test]
async fn malformed_delete_body_does_not_remove_the_conversation() -> TestResult<()> {
    let fixture = Fixture::start().await?;
    let router = fixture.router();
    let (status, created) = create(&router, "parity-conversation", "bound", "Preserve").await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let (status, denied) = send_raw(&router, Method::DELETE, ITEM, Body::from("{"), None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{denied}");
    let (status, found) = send(&router, Method::GET, ITEM, Value::Null, None).await?;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["thread"]["title"], "Preserve");
    Ok(())
}

#[tokio::test]
async fn delete_waits_for_concurrent_parent_locked_append_and_removes_its_items() -> TestResult<()>
{
    let fixture = Fixture::start().await?;
    let router = fixture.router();
    let (status, created) = create(&router, "parity-conversation", "bound", "Concurrent").await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let mut writer = fixture.pool.begin().await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *writer)
        .await?;
    let content = json!({"format":2,"parts":[{"type":"text","text":"Last write"}]}).to_string();
    let message = mastra_pg::mastra_memory::NewMessage {
        id: "racing-item",
        thread_id: "parity-conversation",
        resource_id: "bound",
        content: &content,
        role: "assistant",
        created_at: None,
    };
    mastra_pg::mastra_memory::append_turn_in(&mut writer, &[message], None).await?;
    let mut delete = std::pin::pin!(send(&router, Method::DELETE, ITEM, Value::Null, None));
    tokio::select! {
        result = &mut delete => return Err(format!("delete bypassed writer: {:?}", result?).into()),
        blocked = wait_for_blocked_delete(&fixture.pool, pid) => blocked?,
    }
    writer.commit().await?;
    let (status, body) = delete.await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM mastra_messages WHERE thread_id='parity-conversation'",
    )
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(count, 0, "successful DELETE left an orphaned append");
    Ok(())
}

async fn wait_for_blocked_delete(pool: &PgPool, writer_pid: i32) -> TestResult<()> {
    timeout(LIMIT, async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE pid <> $1 AND $1 = ANY(pg_blocking_pids(pid)))",
            ).bind(writer_pid).fetch_one(pool).await?;
            if blocked {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    }).await??;
    Ok(())
}
