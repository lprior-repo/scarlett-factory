use std::error::Error;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{HeaderValue, Method, Request, StatusCode, header};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::time::{Duration, timeout};
use tower::ServiceExt as _;

use super::conversations::ConversationScope;

const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const PROJECT_B: &str = "00000000-0000-4000-8000-000000000002";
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
        let storage = crate::units::agent_controller::test_support::storage_at(&db.url());
        let pool = storage.pool.clone();
        crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
        for project in [PROJECT, PROJECT_B] {
            sqlx::query(
                "INSERT INTO public.projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Fixture',now(),now()) ON CONFLICT (id) DO NOTHING",
            )
            .bind(project)
            .execute(&pool)
            .await?;
        }
        let router = crate::units::test_app(storage);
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
        self.send_as(method, path, Some(PROJECT), resource, body)
            .await
    }

    async fn send_as(
        &self,
        method: Method,
        path: &str,
        project: Option<&str>,
        resource: Option<&str>,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header("origin", "http://localhost")
            .header(header::HOST, HeaderValue::from_static("localhost"));
        if let Some(project) = project {
            builder = builder.header("x-scarlett-project", project);
        }
        if let Some(resource) = resource {
            builder = builder.extension(ConversationScope(resource.to_owned()));
        }
        let request = match body {
            Some(value) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(value.to_string()))?,
            None => builder.body(Body::empty())?,
        };
        self.execute(request).await
    }

    async fn execute(
        &self,
        mut request: Request<Body>,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        request
            .extensions_mut()
            .insert(crate::connection_metadata::ConnectionMetadata::new(
                std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
                std::net::SocketAddr::from(([127, 0, 0, 1], 4111)),
            ));
        let response = timeout(REQUEST_LIMIT, self.router.clone().oneshot(request)).await??;
        let status = response.status();
        let bytes = timeout(REQUEST_LIMIT, to_bytes(response.into_body(), 64 * 1024)).await??;
        let payload: Value = serde_json::from_slice(&bytes)?;
        Ok((status, payload))
    }

    async fn create_conversation(
        &self,
        body: Value,
        resource: Option<&str>,
    ) -> Result<Value, Box<dyn Error>> {
        let (status, payload) = self
            .send(Method::POST, "/api/v1/conversations", resource, Some(body))
            .await?;
        assert_eq!(status, StatusCode::OK, "{payload}");
        Ok(payload)
    }

    async fn thread_resource(&self, thread_id: &str) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar::<_, String>(
            "SELECT \"resourceId\" FROM public.scarlett_threads WHERE id = $1",
        )
        .bind(thread_id)
        .fetch_optional(&self.pool)
        .await
    }

    async fn message_count(&self, thread_id: &str) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM public.scarlett_messages WHERE thread_id = $1",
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
            r#"INSERT INTO public.scarlett_messages
                   (id, thread_id, content, role, type, "createdAt", "createdAtZ", "resourceId")
               VALUES
                   ($1, $2, $3, 'user', 'text', '2026-01-01 00:00:00', '2026-01-01T00:00:00Z', $4),
                   ($5, $2, $6, 'assistant', 'text', '2026-01-02 00:00:00', '2026-01-02T00:00:00Z', $4)"#,
        )
        .bind(USER_MESSAGE)
        .bind(thread_id)
        .bind(json!({"format": 2, "parts": ["unrecognized", {"type": "text", "text": "hello mounted world"}]}).to_string())
        .bind(resource_id)
        .bind(ASSISTANT_MESSAGE)
        .bind(
            json!({"format": 2, "parts": [{"type": "tool-invocation", "toolInvocation": {
                "toolName": "read_file",
                "toolCallId": CALL_ID,
                "args": null,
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
    assert_eq!(
        fixture.thread_resource(thread_id).await?,
        Some(RESOURCE_A.to_owned())
    );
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
        .send(
            Method::GET,
            &format!("/api/v1/conversations/{thread_id}"),
            None,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["object"], json!("conversation"));
    assert_eq!(fetched["id"], json!(thread_id));
    assert_eq!(fetched["thread"]["resourceId"], json!(RESOURCE_A));
    assert_eq!(fetched["thread"]["metadata"], Value::Null);
    assert_no_model_surface(&fetched);
    let (status, missing) = fixture
        .send(
            Method::GET,
            "/api/v1/conversations/absent-mounted",
            None,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        missing["error"],
        json!("Conversation absent-mounted was not found")
    );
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
        .send(
            Method::GET,
            &format!("/api/v1/conversations/{thread_id}/items"),
            None,
            None,
        )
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
        json!({})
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
        .send(
            Method::DELETE,
            &format!("/api/v1/conversations/{thread_id}"),
            None,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["object"], json!("conversation.deleted"));
    assert_eq!(deleted["id"], json!(thread_id));
    assert_eq!(deleted["deleted"], json!(true));
    assert_eq!(fixture.thread_resource(thread_id).await?, None);
    assert_eq!(fixture.message_count(thread_id).await?, 0);
    assert_eq!(fixture.run_count().await?, 0);
    let (status, missing) = fixture
        .send(
            Method::GET,
            &format!("/api/v1/conversations/{thread_id}"),
            None,
            None,
        )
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
        .send(
            Method::GET,
            &format!("/api/v1/conversations/{thread_id}"),
            Some(RESOURCE_B),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(fetched, denial);
    let (status, items) = fixture
        .send(
            Method::GET,
            &format!("/api/v1/conversations/{thread_id}/items"),
            Some(RESOURCE_B),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(items, denial);
    let (status, deleted) = fixture
        .send(
            Method::DELETE,
            &format!("/api/v1/conversations/{thread_id}"),
            Some(RESOURCE_B),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(deleted, denial);
    let (status, fetched) = fixture
        .send(
            Method::GET,
            &format!("/api/v1/conversations/{thread_id}"),
            None,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(fetched["id"], json!(thread_id));
    assert_eq!(
        fixture.thread_resource(thread_id).await?,
        Some(RESOURCE_A.to_owned())
    );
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
async fn mounted_conversations_delete_rechecks_owner_under_lock() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let id = "mounted-transfer";
    fixture
        .create_conversation(
            json!({"agent_id":AGENT,"conversation_id":id,"resource_id":RESOURCE_A}),
            None,
        )
        .await?;
    fixture.seed_messages(id, RESOURCE_A).await?;
    let mut guard = fixture.pool.begin().await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *guard)
        .await?;
    sqlx::query(r#"UPDATE public.scarlett_threads SET "resourceId" = $1 WHERE id = $2"#)
        .bind(RESOURCE_B)
        .bind(id)
        .execute(&mut *guard)
        .await?;
    let sent = tokio::spawn(async move {
        let response = fixture
            .send(
                Method::DELETE,
                "/api/v1/conversations/mounted-transfer",
                Some(RESOURCE_A),
                None,
            )
            .await
            .map_err(|error| error.to_string());
        (fixture, response)
    });
    let observed = timeout(Duration::from_secs(3), async {
        loop {
            let waiting: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))")
                .bind(pid).fetch_one(&mut *guard).await?;
            if waiting { return Ok::<_, sqlx::Error>(()); }
            sqlx::query("SELECT pg_stat_clear_snapshot()").execute(&mut *guard).await?;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }).await;
    guard.commit().await?;
    let (fixture, response) = sent.await?;
    observed??;
    let (status, body) = response?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        fixture.thread_resource(id).await?.as_deref(),
        Some(RESOURCE_B)
    );
    assert_eq!(fixture.message_count(id).await?, 2);
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_reuse_and_reserved_namespace() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let id = "mounted-reuse";
    let original = fixture
        .create_conversation(
            json!({"agent_id":AGENT,"conversation_id":id,"title":"first","metadata":{"old":true}}),
            Some(RESOURCE_A),
        )
        .await?;
    let revised = fixture
        .create_conversation(
            json!({"agent_id":AGENT,"conversation_id":id,"title":"second","metadata":{"new":true}}),
            Some(RESOURCE_A),
        )
        .await?;
    assert_eq!(revised["id"], id);
    assert_eq!(revised["thread"]["title"], "second");
    assert_eq!(revised["thread"]["metadata"], json!({"new":true}));
    assert_eq!(
        revised["thread"]["createdAt"],
        original["thread"]["createdAt"]
    );
    assert_eq!(
        fixture.thread_resource(id).await?.as_deref(),
        Some(RESOURCE_A)
    );
    let (status, empty) = fixture
        .send(
            Method::GET,
            "/api/v1/conversations/mounted-reuse/items",
            Some(RESOURCE_A),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(
        empty,
        json!({"object":"list","data":[],"first_id":null,"last_id":null,"has_more":false})
    );
    let reserved = "scarlett-queue:mounted-denied";
    let (status, body) = fixture
        .send(
            Method::POST,
            "/api/v1/conversations",
            Some(RESOURCE_A),
            Some(json!({"agent_id": AGENT, "conversation_id": reserved})),
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(fixture.thread_resource(reserved).await?, None);
    let (status, body) = fixture
        .send(
            Method::DELETE,
            "/api/v1/conversations/scarlett-queue%3Amounted-denied",
            Some(RESOURCE_A),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_items_bound_and_foreign_refusal() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let id = "mounted-byte-cap";
    fixture
        .create_conversation(
            json!({"agent_id":AGENT,"conversation_id":id}),
            Some(RESOURCE_A),
        )
        .await?;
    let path = "/api/v1/conversations/mounted-byte-cap/items";
    sqlx::query(r#"INSERT INTO public.scarlett_messages (id,thread_id,content,role,type,"createdAt") VALUES ('oversized',$1,repeat('x', 8388609),'user','text',now())"#)
        .bind(id).execute(&fixture.pool).await?;
    let (status, body) = fixture
        .send(Method::GET, path, Some(RESOURCE_B), None)
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = fixture
        .send(Method::GET, path, Some(RESOURCE_A), None)
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(
        body,
        json!({"error":"Conversation items exceed the response budget"})
    );
    assert_eq!(fixture.message_count(id).await?, 1);
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_honors_media_and_ignores_client_scope_header()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let request = Request::builder().extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/v1/conversations")
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-resource-id", RESOURCE_B)
        .header("x-scarlett-project", PROJECT)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=scoped")
        .body(Body::from(format!("--scoped\r\nContent-Disposition: form-data; name=\"agent_id\"\r\n\r\n{AGENT}\r\n--scoped\r\nContent-Disposition: form-data; name=\"resource_id\"\r\n\r\n{RESOURCE_A}\r\n--scoped--\r\n")))?;
    let (status, created) = fixture.execute(request).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let id = created["id"].as_str().ok_or("missing conversation id")?;
    assert_eq!(
        fixture.thread_resource(id).await?.as_deref(),
        Some(RESOURCE_A)
    );
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::DELETE)
        .uri(format!("/api/v1/conversations/{id}"))
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", PROJECT)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=scoped")
        .body(Body::from("not a multipart body"))?;
    let (status, body) = fixture.execute(request).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        fixture.thread_resource(id).await?.as_deref(),
        Some(RESOURCE_A)
    );
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_agent_gates() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let (status, payload) = fixture
        .send(
            Method::POST,
            "/api/v1/conversations",
            None,
            Some(json!({"title": "no agent"})),
        )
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
    assert_eq!(
        payload["error"],
        json!("Agent with id ghost-mounted not found")
    );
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

#[tokio::test]
async fn conversation_path_parameter_round_trips_encoded_slash_and_percent()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let id = "ticket/50%";
    let created = fixture
        .create_conversation(
            json!({"agent_id":AGENT,"conversation_id":id,"resource_id":RESOURCE_A}),
            Some(RESOURCE_A),
        )
        .await?;
    assert_eq!(created["id"], id);
    let (status, found) = fixture
        .send(
            Method::GET,
            "/api/v1/conversations/ticket%2F50%25",
            Some(RESOURCE_A),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(found["id"], id);
    Ok(())
}

#[tokio::test]
async fn conversation_delete_waits_for_parent_locked_append() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let id = "conversation-append-delete-race";
    fixture
        .create_conversation(
            json!({"agent_id":AGENT,"conversation_id":id,"resource_id":RESOURCE_A}),
            Some(RESOURCE_A),
        )
        .await?;
    let mut writer = fixture.pool.begin().await?;
    let pid: i32 = sqlx::query_scalar("SELECT pg_backend_pid()")
        .fetch_one(&mut *writer)
        .await?;
    let content = json!({"format":2,"parts":[{"type":"text","text":"last write"}]}).to_string();
    let message = scarlett_runtime::pg::scarlett_memory::NewMessage {
        id: "race-message",
        thread_id: id,
        resource_id: RESOURCE_A,
        content: &content,
        role: "assistant",
        created_at: None,
    };
    scarlett_runtime::pg::scarlett_memory::append_turn_in(&mut writer, &[message], None).await?;
    let path = format!("/api/v1/conversations/{id}");
    let mut delete = std::pin::pin!(fixture.send(Method::DELETE, &path, Some(RESOURCE_A), None));
    let blocked = async {
        loop {
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM pg_stat_activity
                 WHERE pid <> $1 AND $1 = ANY(pg_blocking_pids(pid)))",
            )
            .bind(pid)
            .fetch_one(&fixture.pool)
            .await?;
            if blocked {
                break Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        result = &mut delete => return Err(format!("delete bypassed writer: {:?}", result?).into()),
        observed = timeout(REQUEST_LIMIT, blocked) => observed??,
    }
    writer.commit().await?;
    let (status, body) = delete.await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(fixture.message_count(id).await?, 0);
    assert_eq!(fixture.thread_resource(id).await?, None);
    Ok(())
}

#[tokio::test]
async fn conversation_items_serialize_tool_numbers_like_the_original_client()
-> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let created = fixture
        .create_conversation(json!({"agent_id":AGENT,"conversation_id":""}), None)
        .await?;
    let id = created["id"]
        .as_str()
        .ok_or("missing generated conversation id")?;
    uuid::Uuid::parse_str(id)?;
    assert_eq!(created["thread"]["resourceId"], id);
    let content = r#"{"format":2,"parts":[{"type":"tool-invocation","toolInvocation":{"toolCallId":"saved-call","toolName":"lookup","args":{"n":9007199254740993,"large":1e21,"small":1e-7},"result":{"two":2.0}}}]}"#;
    sqlx::query(
        r#"INSERT INTO public.scarlett_messages
        (id,thread_id,content,role,type,"createdAt","createdAtZ","resourceId")
        VALUES ('call',$1,$2,'assistant','text',now(),now(),$1)"#,
    )
    .bind(id)
    .bind(content)
    .execute(&fixture.pool)
    .await?;
    let (status, items) = fixture
        .send(
            Method::GET,
            &format!("/api/v1/conversations/{id}/items"),
            None,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{items}");
    assert_eq!(
        items["data"][0]["arguments"],
        r#"{"n":9007199254740992,"large":1e+21,"small":1e-7}"#
    );
    assert_eq!(items["data"][1]["output"], r#"{"two":2}"#);
    Ok(())
}

#[tokio::test]
async fn mounted_v1_gate_authenticates_loopback_and_remote_callers() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let path = "/api/v1/conversations/conversation-auth-gate";
    let created = fixture
        .create_conversation(
            json!({"agent_id": AGENT, "conversation_id": "conversation-auth-gate"}),
            None,
        )
        .await?;
    assert_eq!(created["id"], json!("conversation-auth-gate"));

    let mut remote = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", PROJECT)
        .body(Body::empty())?;
    remote
        .extensions_mut()
        .insert(crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::from(([192, 0, 2, 1], 12345)),
            std::net::SocketAddr::from(([127, 0, 0, 1], 4111)),
        ));
    let response = timeout(REQUEST_LIMIT, fixture.router.clone().oneshot(remote)).await??;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let mut foreign = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(path)
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", PROJECT_B)
        .body(Body::empty())?;
    foreign
        .extensions_mut()
        .insert(crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
            std::net::SocketAddr::from(([127, 0, 0, 1], 4111)),
        ));
    let response = timeout(REQUEST_LIMIT, fixture.router.clone().oneshot(foreign)).await??;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn mounted_conversations_are_isolated_by_project() -> Result<(), Box<dyn Error>> {
    let fixture = Fixture::start().await?;
    let (status, missing) = fixture
        .send_as(
            Method::POST,
            "/api/v1/conversations",
            None,
            None,
            Some(json!({"agent_id": AGENT, "resource_id": RESOURCE_A})),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    for project in ["not-a-uuid", "00000000-0000-4000-8000-000000000099"] {
        let (status, unknown) = fixture
            .send_as(
                Method::POST,
                "/api/v1/conversations",
                Some(project),
                None,
                Some(json!({"agent_id": AGENT, "resource_id": RESOURCE_A})),
            )
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
    }
    let created = fixture
        .create_conversation(json!({"agent_id": AGENT, "resource_id": RESOURCE_A}), None)
        .await?;
    let id = created["id"].as_str().ok_or("missing conversation id")?;
    for path in [
        format!("/api/v1/conversations/{id}"),
        format!("/api/v1/conversations/{id}/items"),
    ] {
        let (status, foreign) = fixture
            .send_as(Method::GET, &path, Some(PROJECT_B), None, None)
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{foreign}");
    }
    let (status, foreign) = fixture
        .send_as(
            Method::DELETE,
            &format!("/api/v1/conversations/{id}"),
            Some(PROJECT_B),
            None,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{foreign}");
    let (status, stored) = fixture
        .send(
            Method::GET,
            &format!("/api/v1/conversations/{id}"),
            None,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["id"], json!(id));
    let (status, collision) = fixture
        .send_as(
            Method::POST,
            "/api/v1/conversations",
            Some(PROJECT_B),
            None,
            Some(json!({
                "agent_id": AGENT,
                "resource_id": RESOURCE_B,
                "conversation_id": id
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{collision}");
    assert_eq!(collision["error"]["code"], "BRANCH_MUTATION_CONFLICT");
    let distinct = uuid::Uuid::new_v4().to_string();
    let (status, other) = fixture
        .send_as(
            Method::POST,
            "/api/v1/conversations",
            Some(PROJECT_B),
            None,
            Some(json!({
                "agent_id": AGENT,
                "resource_id": RESOURCE_B,
                "conversation_id": distinct
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{other}");
    assert_eq!(other["id"], json!(distinct));
    let owner: Option<String> =
        sqlx::query_scalar("SELECT project_id::text FROM public.scarlett_threads WHERE id = $1")
            .bind(&distinct)
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(owner.as_deref(), Some(PROJECT_B));
    let (status, hidden) = fixture
        .send(
            Method::GET,
            &format!("/api/v1/conversations/{distinct}"),
            None,
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
    Ok(())
}
