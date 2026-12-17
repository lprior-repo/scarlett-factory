use std::error::Error;
use std::sync::Arc;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tokio::time::{Duration, timeout};
use tower::ServiceExt as _;

const REQUEST_LIMIT: Duration = Duration::from_secs(10);
const AGENT: &str = "code-agent";
const RESOURCE_A: &str = "res-mounted-a";
const RESOURCE_B: &str = "res-mounted-b";
const USER_MESSAGE: &str = "msg-mounted-user";
const ASSISTANT_MESSAGE: &str = "msg-mounted-assistant";
const CALL_ID: &str = "call-mounted-1";

struct Fixture {
    _db: ReplayDb,
    router: Router,
    pool: sqlx::PgPool,
}

impl Fixture {
    async fn start() -> Result<Self, Box<dyn Error>> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let storage =
            crate::units::factory_mastra_api_agent_controller::test_support::storage_at(&db.url());
        let pool = storage.pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        let (_shutdown, shutdown_rx) = watch::channel(false);
        let router = crate::units::router(
            storage,
            Arc::default(),
            Arc::new(Notify::new()),
            crate::units::Original::Disabled,
            crate::units::DispatchRuntime::new(pool.clone(), shutdown_rx),
        );
        Ok(Self {
            _db: db,
            router,
            pool,
        })
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        resource: Option<&str>,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, HeaderValue::from_static("localhost"));
        if let Some(resource) = resource {
            builder = builder.header("x-resource-id", resource);
        }
        let request = match body {
            Some(value) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(value.to_string()))?,
            None => builder.body(Body::empty())?,
        };
        let response = timeout(REQUEST_LIMIT, self.router.clone().oneshot(request)).await??;
        let status = response.status();
        let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        let payload: Value = serde_json::from_slice(&bytes)?;
        Ok((status, payload))
    }

    async fn create_conversation(&self, body: Value, resource: Option<&str>) -> Result<Value, Box<dyn Error>> {
        let (status, payload) = self
            .send(Method::POST, "/api/v1/conversations", resource, Some(body))
            .await?;
        assert_eq!(status, StatusCode::OK, "{payload}");
        Ok(payload)
    }

    async fn thread_resource(&self, thread_id: &str) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar::<_, String>(
            "SELECT \"resourceId\" FROM public.mastra_threads WHERE id = $1",
        )
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await
    }

    async fn message_count(&self, thread_id: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.mastra_messages WHERE thread_id = $1",
        )
        .bind(thread_id)
        .fetch_one(&self.pool)
        .await
    }

    async fn run_count(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM public.factory_open_runs")
            .fetch_one(&self.pool)
            .await
    }

    async fn seed_messages(&self, thread_id: &str, resource_id: &str) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO public.mastra_messages
                   (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES
                   ($1, $2, $3, 'user', 'text', '2026-01-01 00:00:00', '2026-01-01T00:00:00Z', $4),
                   ($5, $2, $6, 'assistant', 'text', '2026-01-02 00:00:00', '2026-01-02T00:00:00Z', $4)"#,
        )
        .bind(USER_MESSAGE)
        .bind(thread_id)
        .bind(json!({"format": 2, "parts": [{"type": "text", "text": "hello mounted world"}]}).to_string())
        .bind(resource_id)
        .bind(ASSISTANT_MESSAGE)
        .bind(
            json!({"format": 2, "parts": [{"type": "tool-invocation", "toolInvocation": {
                "toolName": "read_file",
                "toolCallId": CALL_ID,
                "args": {"path": "src/main.rs"},
                "result": "file contents"
            }}]})
            .to_string(),
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn assert_no_model_surface(payload: &Value) {
    assert!(payload.get("model").is_none(), "{payload}");
    assert!(payload.get("usage").is_none(), "{payload}");
}

#[tokio::test]
async fn mounted_conversations_create_persists_thread_without_llm() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let payload = fixture
        .create_conversation(
            json!({
                "agent_id": AGENT,
                "title": "Mounted conversation",
                "resource_id": RESOURCE_A,
                "metadata": {"k": "v"}
            }),
            None,
        )
        .await?;
    assert_eq!(payload["object"], json!("conversation"));
    let thread_id = payload["id"].as_str().ok_or("conversation id missing")?;
    assert_eq!(payload["thread"]["id"], json!(thread_id));
    assert_eq!(payload["thread"]["resourceId"], json!(RESOURCE_A));
    assert_eq!(payload["thread"]["title"], json!("Mounted conversation"));
    assert_eq!(payload["thread"]["metadata"], json!({"k": "v"}));
    assert_no_model_surface(&payload);
    assert_eq!(fixture.thread_resource(thread_id).await?, Some(RESOURCE_A.to_owned()));
    assert_eq!(fixture.message_count(thread_id).await?, 0);
    assert_eq!(fixture.run_count().await?, 0);
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_get_roundtrip_and_missing() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let payload = fixture
        .create_conversation(json!({"agent_id": AGENT, "resource_id": RESOURCE_A}), None)
        .await?;
    let thread_id = payload["id"].as_str().ok_or("conversation id missing")?;
    let (status, fetched) = fixture
        .send(Method::GET, &format!("/api/v1/conversations/{thread_id}"), None, None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["object"], json!("conversation"));
    assert_eq!(fetched["id"], json!(thread_id));
    assert_eq!(fetched["thread"]["resourceId"], json!(RESOURCE_A));
    assert_eq!(fetched["thread"]["metadata"], Value::Null);
    assert_no_model_surface(&fetched);
    let (status, missing) = fixture
        .send(Method::GET, "/api/v1/conversations/absent-mounted", None, None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(missing["error"], json!("Conversation absent-mounted was not found"));
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_items_project_stored_messages() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let payload = fixture
        .create_conversation(json!({"agent_id": AGENT, "resource_id": RESOURCE_A}), None)
        .await?;
    let thread_id = payload["id"].as_str().ok_or("conversation id missing")?;
    fixture.seed_messages(thread_id, RESOURCE_A).await?;
    let (status, items) = fixture
        .send(Method::GET, &format!("/api/v1/conversations/{thread_id}/items"), None, None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(items["object"], json!("list"));
    assert_eq!(items["has_more"], json!(false));
    let data = items["data"].as_array().ok_or("items data missing")?;
    assert_eq!(data.len(), 3, "{data:?}");
    assert_eq!(data[0]["type"], json!("message"));
    assert_eq!(data[0]["role"], json!("user"));
    assert_eq!(data[0]["content"][0]["text"], json!("hello mounted world"));
    let call = data
        .iter()
        .find(|item| item["type"] == json!("function_call"))
        .ok_or("function_call item missing")?;
    assert_eq!(call["id"], json!(CALL_ID));
    assert_eq!(call["name"], json!("read_file"));
    assert_eq!(
        serde_json::from_str::<Value>(call["arguments"].as_str().ok_or("arguments missing")?)?,
        json!({"path": "src/main.rs"})
    );
    let output = data
        .iter()
        .find(|item| item["type"] == json!("function_call_output"))
        .ok_or("function_call_output item missing")?;
    assert_eq!(output["call_id"], json!(CALL_ID));
    assert_eq!(output["output"], json!("file contents"));
    assert_eq!(items["first_id"], json!(USER_MESSAGE));
    assert_eq!(items["last_id"], json!(format!("{CALL_ID}:output")));
    assert_no_model_surface(&items);
    assert_eq!(fixture.run_count().await?, 0);
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_delete_removes_thread_and_messages() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let payload = fixture
        .create_conversation(json!({"agent_id": AGENT, "resource_id": RESOURCE_A}), None)
        .await?;
    let thread_id = payload["id"].as_str().ok_or("conversation id missing")?;
    fixture.seed_messages(thread_id, RESOURCE_A).await?;
    let (status, deleted) = fixture
        .send(Method::DELETE, &format!("/api/v1/conversations/{thread_id}"), None, None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["object"], json!("conversation.deleted"));
    assert_eq!(deleted["id"], json!(thread_id));
    assert_eq!(deleted["deleted"], json!(true));
    assert_eq!(fixture.thread_resource(thread_id).await?, None);
    assert_eq!(fixture.message_count(thread_id).await?, 0);
    let (status, missing) = fixture
        .send(Method::GET, &format!("/api/v1/conversations/{thread_id}"), None, None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing["error"],
        json!(format!("Conversation {thread_id} was not found"))
    );
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_cross_resource_denial() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let payload = fixture
        .create_conversation(json!({"agent_id": AGENT, "resource_id": RESOURCE_A}), None)
        .await?;
    let thread_id = payload["id"].as_str().ok_or("conversation id missing")?;
    fixture.seed_messages(thread_id, RESOURCE_A).await?;
    let denial = json!({"error": "Access denied: thread belongs to a different resource"});
    let (status, fetched) = fixture
        .send(Method::GET, &format!("/api/v1/conversations/{thread_id}"), Some(RESOURCE_B), None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(fetched, denial);
    let (status, items) = fixture
        .send(Method::GET, &format!("/api/v1/conversations/{thread_id}/items"), Some(RESOURCE_B), None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(items, denial);
    let (status, deleted) = fixture
        .send(Method::DELETE, &format!("/api/v1/conversations/{thread_id}"), Some(RESOURCE_B), None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(deleted, denial);
    let (status, fetched) = fixture
        .send(Method::GET, &format!("/api/v1/conversations/{thread_id}"), None, None)
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["id"], json!(thread_id));
    assert_eq!(fixture.thread_resource(thread_id).await?, Some(RESOURCE_A.to_owned()));
    let (status, created) = fixture
        .send(
            Method::POST,
            "/api/v1/conversations",
            Some(RESOURCE_B),
            Some(json!({"agent_id": AGENT, "conversation_id": thread_id})),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(created, denial);
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_agent_gates() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let (status, payload) = fixture
        .send(Method::POST, "/api/v1/conversations", None, Some(json!({"title": "no agent"})))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        payload["issues"][0],
        json!({"field": "agent_id", "message": "Invalid input: expected string, received undefined"})
    );
    let (status, payload) = fixture
        .send(
            Method::POST,
            "/api/v1/conversations",
            None,
            Some(json!({"agent_id": "ghost-mounted"})),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(payload["error"], json!("Agent with id ghost-mounted not found"));
    let (status, payload) = fixture
        .send(
            Method::POST,
            "/api/v1/conversations",
            None,
            Some(json!({"agent_id": "workflow-builder"})),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        payload["error"],
        json!("Agent \"workflow-builder\" does not have memory configured")
    );
    Ok(())
}