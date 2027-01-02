use std::error::Error;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use axum::response::IntoResponse;
use axum::routing::post;
use axum::{Json, Router};
use replay_db_rs::{ReplayDb, ToolPaths};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::process::Command;
use tower::ServiceExt as _;

use super::conversations::ConversationScope;

const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const PROJECT_B: &str = "00000000-0000-4000-8000-000000000002";

#[path = "responses-context-schema-tests.rs"]
mod context_schema_tests;
#[path = "responses-lineage-tests.rs"]
mod lineage;
use lineage::{assert_wire_history, assert_wire_message, response_count};

const CHILD: &str = "SCARLETT_RESPONSES_NATIVE_CHILD";
const RESPONSES: &str = "/api/v1/responses";
const AGENTS: &str = "/api/stored/agents";
const BLOCKS: &str = "/api/stored/prompt-blocks";
const PROMPT_AGENT: &str = "mounted-composed-agent";
const COMPOSED_INSTRUCTIONS: &str = "Literal {{city}}\n\nLegacy prose\n\nPublished in Montréal; unknown=.\n\nInline for Ada.\n\nLast";
const FILTERED_INSTRUCTIONS: &str = "Literal {{city}}\n\nLegacy prose\n\nInline for Ada.\n\nLast";
const AGENT: &str = "mounted-response-agent";
const OWNER: &str = "mounted-owner";
const MODEL: &str = "gpt-4o-mini";
const CONFIGURED_INSTRUCTIONS: &str = "Use the configured tone.";
const TEST_REPLY: &str = "Result from the owned loopback provider.";
const JSON_OBJECT_INJECTION: &str = "JSON schema:\n{\"type\":\"object\",\"additionalProperties\":true}\nYou MUST answer with a JSON object that matches the JSON schema above.";
const UPSTREAM_ID: &str = "resp_fixture_upstream";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

fn loopback() -> crate::connection_metadata::ConnectionMetadata {
    crate::connection_metadata::ConnectionMetadata::new(
        std::net::SocketAddr::from(([127, 0, 0, 1], 12345)),
        std::net::SocketAddr::from(([127, 0, 0, 1], 4111)),
    )
}

type TestResult<T = ()> = Result<T, Box<dyn Error>>;
type Captured = Arc<Mutex<Vec<(HeaderMap, Value)>>>;

struct Fixture {
    router: Router,
    pool: sqlx::PgPool,
}

impl Fixture {
    async fn start(url: &str) -> TestResult<Self> {
        let storage = super::agent_controller::test_support::storage_at(url);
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
        let router = crate::units::stored_resources::test_support::mount(
            &pool,
            crate::units::test_app(storage),
        )
        .await?;
        Ok(Self { router, pool })
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        scope: Option<&str>,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        self.send_as(method, path, Some(PROJECT), scope, body).await
    }

    async fn send_as(
        &self,
        method: Method,
        path: &str,
        project: Option<&str>,
        scope: Option<&str>,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .extension(loopback());
        if let Some(project) = project {
            builder = builder.header("x-scarlett-project", project);
        }
        if let Some(scope) = scope {
            builder = builder.extension(ConversationScope(scope.to_owned()));
        }
        let request = match body {
            Some(body) => builder
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))?,
            None => builder.body(Body::empty())?,
        };
        let result =
            tokio::time::timeout(REQUEST_TIMEOUT, self.router.clone().oneshot(request)).await??;
        let status = result.status();
        let bytes = tokio::time::timeout(REQUEST_TIMEOUT, to_bytes(result.into_body(), 64 * 1024))
            .await??;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    async fn send_raw(
        &self,
        path: &str,
        scope: Option<&str>,
        body: Value,
    ) -> TestResult<(StatusCode, HeaderMap, String)> {
        let mut builder = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri(path)
            .header("origin", "http://localhost")
            .header(header::HOST, "localhost")
            .header("x-scarlett-project", PROJECT)
            .header(header::CONTENT_TYPE, "application/json")
            .extension(loopback());
        if let Some(scope) = scope {
            builder = builder.extension(ConversationScope(scope.to_owned()));
        }
        let request = builder.body(Body::from(body.to_string()))?;
        let result =
            tokio::time::timeout(REQUEST_TIMEOUT, self.router.clone().oneshot(request)).await??;
        let status = result.status();
        let headers = result.headers().clone();
        let bytes =
            tokio::time::timeout(REQUEST_TIMEOUT, to_bytes(result.into_body(), 1024 * 1024))
                .await??;
        Ok((status, headers, String::from_utf8(bytes.to_vec())?))
    }

    async fn seed(&self, config: Value) -> TestResult {
        let (status, body) = self.send(Method::POST, AGENTS, None, Some(config)).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body["resolvedVersionId"].is_string(), "{body}");
        Ok(())
    }

    // Older instruction arrays can still be read but no longer pass create validation.
    async fn seed_older_instructions(&self, mut agent: Value) -> TestResult {
        let instructions = agent["instructions"].take();
        agent["instructions"] = json!(CONFIGURED_INSTRUCTIONS);
        let (status, body) = self.send(Method::POST, AGENTS, None, Some(agent)).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let result = sqlx::query("UPDATE scarlett_agent_versions SET instructions=$1 WHERE id=$2")
            .bind(instructions.to_string())
            .bind(body["resolvedVersionId"].as_str())
            .execute(&self.pool)
            .await?;
        assert_eq!(result.rows_affected(), 1);
        Ok(())
    }

    async fn counts(&self) -> TestResult<(i64, i64)> {
        Ok(sqlx::query_as("SELECT (SELECT count(*) FROM public.scarlett_threads), (SELECT count(*) FROM public.scarlett_messages)")
            .fetch_one(&self.pool).await?)
    }
}

fn config(id: &str) -> Value {
    json!({"id":id,"name":"Text agent","instructions":CONFIGURED_INSTRUCTIONS,
        "model":{"provider":"openai","name":MODEL},"visibility":"public","tools":{},
        "memory":{"type":"inline","config":{"options":{"lastMessages":10,"generateTitle":false}}}})
}

async fn check_rejections(fixture: &Fixture) -> TestResult {
    let mut processor = config("processor-agent");
    processor["inputProcessors"] = json!({"steps":[{"type":"step","step":{"id":"configured-processor","providerId":"processor-provider","config":{},"enabledPhases":["processInput"]}}]});
    fixture.seed(processor).await?;
    let mut tools = config("tool-agent");
    tools["tools"] = json!({"registered-tool":{}});
    fixture.seed(tools).await?;
    let mut draft = config("draft-agent");
    draft["autoPublish"] = json!(false);
    fixture.seed(draft).await?;
    let mut private = config("private-agent");
    private["visibility"] = json!("private");
    fixture.seed(private).await?;
    let mut no_memory = config("memoryless-agent");
    no_memory
        .as_object_mut()
        .ok_or("config not an object")?
        .remove("memory");
    fixture.seed(no_memory).await?;
    for (status, body) in [
        (StatusCode::BAD_REQUEST, json!({"input":9,"agent_id":AGENT})),
        (StatusCode::BAD_REQUEST, json!({"input":"hi"})),
        (
            StatusCode::NOT_FOUND,
            json!({"input":"hi","agent_id":"unknown-agent"}),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({"input":"hi","agent_id":AGENT,"store":"true"}),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({"input":"hi","agent_id":AGENT,"stream":null}),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({"agent_id":AGENT,"input":[],"unknown":true}),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({"input":[{"role":"user","content":[{"type":"input_image","image_url":"http://localhost/image"}]}],"agent_id":AGENT}),
        ),
        (
            StatusCode::NOT_FOUND,
            json!({"input":"hi","agent_id":"draft-agent"}),
        ),
        (
            StatusCode::NOT_FOUND,
            json!({"input":"hi","agent_id":"private-agent"}),
        ),
        (
            StatusCode::NOT_IMPLEMENTED,
            json!({"input":"hi","agent_id":"processor-agent"}),
        ),
        (
            StatusCode::NOT_IMPLEMENTED,
            json!({"input":"hi","agent_id":"tool-agent"}),
        ),
        (
            StatusCode::NOT_IMPLEMENTED,
            json!({"input":"hi","agent_id":"workflow-builder"}),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({"input":"hi","agent_id":"memoryless-agent","store":true}),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({"input":"hi","agent_id":"memoryless-agent","conversation_id":"alien-thread"}),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({"input":"hi","agent_id":AGENT,"text":"nope"}),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({"input":"hi","agent_id":AGENT,"text":{}}),
        ),
        (
            StatusCode::BAD_REQUEST,
            json!({"input":"hi","agent_id":AGENT,"text":{"format":{"type":"text"}}}),
        ),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"input":"hi","agent_id":AGENT,"model":"unsupported/model"}),
        ),
        (
            StatusCode::NOT_FOUND,
            json!({"input":"hi","agent_id":AGENT,"conversation_id":"alien-thread"}),
        ),
        (
            StatusCode::NOT_FOUND,
            json!({"input":"hi","previous_response_id":"msg_old"}),
        ),
    ] {
        let (actual, result) = fixture
            .send(Method::POST, RESPONSES, Some(OWNER), Some(body.clone()))
            .await?;
        assert_eq!(actual, status, "request {body}: {result}");
    }
    assert_eq!(fixture.counts().await?, (0, 0));
    Ok(())
}

async fn check_upstream_passthrough_and_memory(fixture: &Fixture) -> TestResult {
    for body in [
        json!({"agent_id":AGENT,"input":"Hi","stream":false,"store":false,
            "providerOptions":{"openai":{"x":1}}}),
        json!({"agent_id":AGENT,"input":"Hi","temperature":0}),
        json!({"agent_id":AGENT,"input":"Hi","tools":[{"type":"function","name":"ignored"}]}),
        json!({"agent_id":AGENT,"input":"Hi","instructions":""}),
        json!({"agent_id":AGENT,"input":""}),
        json!({"agent_id":AGENT,"input":[{"role":"user","content":[{"type":"input_text","text":"Hi"}]}],"unknown":true}),
    ] {
        let (status, response) = fixture
            .send(Method::POST, RESPONSES, Some(OWNER), Some(body.clone()))
            .await?;
        assert_eq!(status, StatusCode::OK, "request {body}: {response}");
        assert_eq!(response["object"], "response", "{response}");
        assert_eq!(response["store"], false, "{response}");
        assert!(
            response["id"]
                .as_str()
                .and_then(|id| id.strip_prefix("msg_"))
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
            "{response}"
        );
    }
    let (status, created) = fixture
        .send(
            Method::POST,
            "/api/v1/conversations",
            Some(OWNER),
            Some(json!({"agent_id":AGENT,"conversation_id":"passthrough-conversation"})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let persisted_before = response_count(fixture).await?;
    let (status, response) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(
                json!({"agent_id":AGENT,"input":"Hi","conversation_id":"passthrough-conversation"}),
            ),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["conversation_id"], "passthrough-conversation");
    assert_eq!(response["store"], false);
    assert_eq!(response_count(fixture).await?, persisted_before);
    sqlx::query("DELETE FROM public.scarlett_threads WHERE id = $1")
        .bind("passthrough-conversation")
        .execute(&fixture.pool)
        .await?;
    let (status, error) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({"input":"Hi","previous_response_id":"resp_missing_agent"})),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert_eq!(error["error"]["code"], "BRANCH_NOT_FOUND");
    let (status, error) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({"input":"Hi","agent_id":"memoryless-agent","store":true})),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(
        error,
        json!({"error":"Stored responses require the target agent to have memory storage configured"})
    );
    let (status, headers, body) = fixture
        .send_raw(
            RESPONSES,
            Some(OWNER),
            json!({"agent_id":AGENT,"input":"Stream please.","stream":true}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        headers[header::CONTENT_TYPE],
        "text/event-stream; charset=utf-8"
    );
    assert_eq!(headers[header::CACHE_CONTROL], "no-cache");
    assert_eq!(headers[header::CONNECTION], "keep-alive");
    assert_eq!(headers["x-accel-buffering"], "no");
    let events: Vec<Value> = body
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(events[0]["type"], "response.created", "{body}");
    assert_eq!(events[0]["sequence_number"], 1, "{body}");
    let last = events.last().ok_or("no events")?;
    assert_eq!(last["type"], "response.completed", "{body}");
    assert!(!body.contains("response.incomplete"), "{body}");
    Ok(())
}

async fn check_anchor(fixture: &Fixture, response: &Value, id: &str, thread: &str) -> TestResult {
    let output = json!([{"id":id,"type":"message","role":"assistant","status":"completed","content":[{
        "type":"output_text","text":TEST_REPLY,"annotations":[],"logprobs":[]}]}]);
    assert_eq!(response["output"], output);
    assert_eq!(
        response["providerOptions"],
        json!({"openai":{"responseId":UPSTREAM_ID}})
    );
    assert_eq!(
        response["usage"],
        json!({"input_tokens":41,"output_tokens":8,"total_tokens":49})
    );
    assert_eq!(response["completed_at"], json!(1_783_515_103));
    let (role, owner, thread_owner, content): (String, String, String, Value) = sqlx::query_as(
        r#"SELECT m.role, m."resourceId", t."resourceId", m.content::jsonb FROM public.scarlett_messages m
           JOIN public.scarlett_threads t ON m.thread_id=t.id WHERE m.id=$1 AND t.id=$2"#,
    ).bind(id).bind(thread).fetch_one(&fixture.pool).await?;
    assert_eq!(
        (role.as_str(), owner.as_str(), thread_owner.as_str()),
        ("assistant", OWNER, OWNER)
    );
    assert_eq!(content["parts"], json!([{"type":"text","text":TEST_REPLY}]));
    let metadata = &content["metadata"]["scarlett"]["response"];
    assert_eq!(metadata["agentId"], AGENT);
    assert_eq!(metadata["messageIds"], json!([id]));
    assert_eq!(metadata["outputItems"], output);
    assert_eq!(metadata["store"], true);
    let user: (String, String) = sqlx::query_as(
        r#"SELECT id, content::jsonb #>> '{parts,0,text}'
        FROM public.scarlett_messages WHERE thread_id=$1 AND role='user'"#,
    )
    .bind(thread)
    .fetch_one(&fixture.pool)
    .await?;
    assert_ne!(user.0, id);
    assert_eq!(user.1, "First prompt.");
    Ok(())
}

async fn check_lineage_guards(fixture: &Fixture, anchor_id: &str, thread: &str) -> TestResult {
    let user_id: String = sqlx::query_scalar(
        "SELECT id FROM public.scarlett_messages WHERE thread_id=$1 AND role='user'",
    )
    .bind(thread)
    .fetch_one(&fixture.pool)
    .await?;
    let user_patch = json!({"parts":[{"type":"text","text":"changed prompt"}]});
    let anchor_patch = json!({"parts":[{"type":"text","text":"changed answer"}]});
    let updates = [
        scarlett_runtime::pg::memory_message_write::MessageUpdate {
            id: &user_id,
            thread_id: None,
            resource_id: None,
            role: None,
            content: Some(&user_patch),
        },
        scarlett_runtime::pg::memory_message_write::MessageUpdate {
            id: anchor_id,
            thread_id: None,
            resource_id: None,
            role: None,
            content: Some(&anchor_patch),
        },
    ];
    assert!(
        scarlett_runtime::pg::memory_message_write::update_messages(&fixture.pool, &updates, None)
            .await
            .is_err()
    );
    let unchanged: (Value, Value) = sqlx::query_as(
        "SELECT (SELECT content::jsonb FROM public.scarlett_messages WHERE id=$1), \
         (SELECT content::jsonb FROM public.scarlett_messages WHERE id=$2)",
    )
    .bind(&user_id)
    .bind(anchor_id)
    .fetch_one(&fixture.pool)
    .await?;
    assert_eq!(unchanged.0["parts"][0]["text"], "First prompt.");
    assert_eq!(unchanged.1["parts"][0]["text"], TEST_REPLY);

    let child_id = format!("msg_{}", uuid::Uuid::new_v4());
    let mut child: Value =
        sqlx::query_scalar("SELECT content::jsonb FROM public.scarlett_messages WHERE id=$1")
            .bind(anchor_id)
            .fetch_one(&fixture.pool)
            .await?;
    child["metadata"]["scarlett"]["response"]["messageIds"] = json!([child_id]);
    child["metadata"]["scarlett"]["response"]["outputItems"][0]["id"] = json!(child_id);
    child["metadata"]["scarlett"]["response"]["parentResponseId"] = json!(anchor_id);
    sqlx::query(
        r#"INSERT INTO public.scarlett_messages (id, thread_id, content, role, type, "resourceId", "createdAt", "createdAtZ")
           VALUES ($1, $2, $3, 'assistant', 'v2', $4, now() AT TIME ZONE 'UTC', now())"#,
    )
    .bind(&child_id)
    .bind(thread)
    .bind(child.to_string())
    .bind(OWNER)
    .execute(&fixture.pool)
    .await?;

    let raw_child: String =
        sqlx::query_scalar("SELECT content FROM public.scarlett_messages WHERE id=$1")
            .bind(&child_id)
            .fetch_one(&fixture.pool)
            .await?;
    let decoded_child: Value = serde_json::from_str(&raw_child)?;
    assert_eq!(
        decoded_child["metadata"]["scarlett"]["response"]["parentResponseId"],
        anchor_id
    );
    let (child_is_anchor, child_parent): (bool, Option<String>) = sqlx::query_as(
        "SELECT public.scarlett_responses_is_anchor(id, role, content), public.scarlett_responses_parent(content) FROM public.scarlett_messages WHERE id=$1",
    )
    .bind(&child_id)
    .fetch_one(&fixture.pool)
    .await?;
    assert!(child_is_anchor);
    assert_eq!(child_parent.as_deref(), Some(anchor_id));

    let response_path = format!("{RESPONSES}/{anchor_id}");
    let (status, error) = fixture
        .send(Method::DELETE, &response_path, Some(OWNER), None)
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert!(
        scarlett_runtime::pg::memory_message_write::delete_messages(
            &fixture.pool,
            &[anchor_id],
            None
        )
        .await
        .is_err()
    );
    assert!(
        sqlx::query(r#"UPDATE public.scarlett_threads SET "resourceId"='other-owner' WHERE id=$1"#)
            .bind(thread)
            .execute(&fixture.pool)
            .await
            .is_err()
    );
    assert!(
        scarlett_runtime::pg::memory_threads::delete_thread(&fixture.pool, thread)
            .await
            .is_err()
    );
    let (still_there, child_there, thread_owner, parent_scope, child_scope): (
        bool,
        bool,
        Option<String>,
        Option<String>,
        Option<String>,
    ) = sqlx::query_as(
        r#"SELECT EXISTS (SELECT 1 FROM public.scarlett_messages WHERE id=$1),
                  EXISTS (SELECT 1 FROM public.scarlett_messages WHERE id=$2),
                  (SELECT "resourceId" FROM public.scarlett_threads WHERE id=$3),
                  (SELECT "resourceId" FROM public.scarlett_messages WHERE id=$1),
                  (SELECT "resourceId" FROM public.scarlett_messages WHERE id=$2)"#,
    )
    .bind(anchor_id)
    .bind(&child_id)
    .bind(thread)
    .fetch_one(&fixture.pool)
    .await?;
    assert!(still_there);
    assert!(child_there);
    assert_eq!(thread_owner.as_deref(), Some(OWNER));
    assert_eq!(parent_scope.as_deref(), Some(OWNER));
    assert_eq!(child_scope.as_deref(), Some(OWNER));
    scarlett_runtime::pg::memory_message_write::delete_messages(
        &fixture.pool,
        &[child_id.as_str()],
        None,
    )
    .await?;
    Ok(())
}

async fn check_lifecycle(fixture: &Fixture) -> TestResult {
    let (status, response) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":AGENT,"input":[{"role":"developer","content":"Context."},
            {"role":"user","content":[{"type":"input_text","text":"First "},{"type":"text","text":"prompt."}]}],
        "stream":false,"store":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let id = response["id"].as_str().ok_or("no response id")?;
    let thread = response["conversation_id"]
        .as_str()
        .ok_or("no conversation id")?;
    assert!(
        id.strip_prefix("msg_")
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
    );
    assert!(uuid::Uuid::parse_str(thread).is_ok());
    assert_eq!(response["object"], "response");
    assert_eq!(response["model"], format!("openai/{MODEL}"));
    assert_eq!(response["status"], "completed");
    assert_eq!(response["store"], true);
    assert_eq!(fixture.counts().await?, (1, 2));
    check_anchor(fixture, &response, id, thread).await?;
    check_lineage_guards(fixture, id, thread).await?;
    let conversation = format!("/api/v1/conversations/{thread}/items");
    let (status, items) = fixture
        .send(Method::GET, &conversation, Some(OWNER), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{items}");
    assert_eq!(items["data"][0]["content"][0]["text"], "First prompt.");
    assert_eq!(items["data"][1]["id"], id);
    assert_eq!(items["data"][1]["content"][0]["text"], TEST_REPLY);
    let path = format!("{RESPONSES}/{id}");
    let (status, stored) = fixture.send(Method::GET, &path, Some(OWNER), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stored, response);
    for method in [Method::GET, Method::DELETE] {
        let (status, body) = fixture
            .send_as(method, &path, Some(PROJECT_B), Some(OWNER), None)
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["error"]["code"], "BRANCH_NOT_FOUND");
    }
    let (status, missing) = fixture
        .send_as(Method::GET, &path, None, Some(OWNER), None)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing}");
    let (status, unknown) = fixture
        .send_as(
            Method::GET,
            &path,
            Some("00000000-0000-4000-8000-000000000099"),
            Some(OWNER),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{unknown}");
    let (status, still) = fixture.send(Method::GET, &path, Some(OWNER), None).await?;
    assert_eq!(status, StatusCode::OK, "{still}");
    assert_eq!(still, response);
    let original: String =
        sqlx::query_scalar("SELECT content FROM public.scarlett_messages WHERE id=$1")
            .bind(id)
            .fetch_one(&fixture.pool)
            .await?;
    let edited =
        json!({"format":2,"parts":[{"type":"text","text":"Edited stored answer"}]}).to_string();
    sqlx::query(
        "ALTER TABLE public.scarlett_messages DISABLE TRIGGER scarlett_responses_message_guard",
    )
    .execute(&fixture.pool)
    .await?;
    sqlx::query("UPDATE public.scarlett_messages SET content=$2 WHERE id=$1")
        .bind(id)
        .bind(edited)
        .execute(&fixture.pool)
        .await?;
    let frozen_result = fixture.send(Method::GET, &path, Some(OWNER), None).await;
    sqlx::query("UPDATE public.scarlett_messages SET content=$2 WHERE id=$1")
        .bind(id)
        .bind(original)
        .execute(&fixture.pool)
        .await?;
    sqlx::query("ALTER TABLE public.scarlett_messages ENABLE ALWAYS TRIGGER scarlett_responses_message_guard")
        .execute(&fixture.pool)
        .await?;
    let (status, frozen) = frozen_result?;
    assert_eq!(status, StatusCode::OK, "{frozen}");
    assert_eq!(frozen, response);
    // D4 (contract section 2/3, ruling D4): a foreign resource GET/DELETE is 404
    // BRANCH_NOT_FOUND. This is decided by storage::lookup returning Ok(None) for
    // caller != row.resource_id (storage.rs), before storage_error is ever involved.
    for method in [Method::GET, Method::DELETE] {
        let (status, body) = fixture
            .send(method, &path, Some("other-resource"), None)
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["code"], "BRANCH_NOT_FOUND");
        assert_eq!(
            body["error"]["message"],
            "Thread branch was not found or is not accessible."
        );
    }
    // D4 does not extend to create: POST with a conversation_id owned by another
    // resource stays 403 (contract section 0 ownership check; section 4 and
    // "Resolved open items: Create on foreign resource"). storage::conversation
    // returns Error::Denied here, which storage_error maps to FORBIDDEN.
    let (status, denied) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some("other-resource"),
            Some(json!({
                "agent_id":AGENT,"input":"Foreign create.","conversation_id":thread,"store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{denied}");
    assert_eq!(
        denied,
        json!({"error":"Access denied: thread belongs to a different resource"})
    );
    assert_eq!(fixture.counts().await?, (1, 2));
    assert_eq!(
        fixture
            .send(Method::DELETE, &path, Some(OWNER), None)
            .await?,
        (
            StatusCode::OK,
            json!({"id":id,"object":"response","deleted":true})
        )
    );
    for method in [Method::GET, Method::DELETE] {
        assert_eq!(
            fixture.send(method, &path, Some(OWNER), None).await?.0,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(fixture.counts().await?, (1, 1));
    let remaining: (String, String) =
        sqlx::query_as("SELECT id, thread_id FROM public.scarlett_messages")
            .fetch_one(&fixture.pool)
            .await?;
    assert_ne!(remaining.0, id);
    assert_eq!(remaining.1, thread);
    let (status, items) = fixture
        .send(Method::GET, &conversation, Some(OWNER), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{items}");
    assert_eq!(items["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(items["data"][0]["id"], remaining.0);
    Ok(())
}

async fn check_no_store_and_failure(fixture: &Fixture) -> TestResult {
    let before = fixture.counts().await?;
    let persisted_before = response_count(fixture).await?;
    let (status, response) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":AGENT,"model":"openai/gpt-4.1-mini","instructions":"Override tone.","input":"Second prompt."
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["model"], "openai/gpt-4.1-mini");
    assert_eq!(response["instructions"], "Override tone.");
    assert_eq!(response["output"][0]["content"][0]["text"], TEST_REPLY);
    assert_eq!(response["store"], false);
    assert_eq!(response["status"], "incomplete");
    assert_eq!(
        response["incomplete_details"],
        json!({"reason":"max_output_tokens"})
    );
    assert_eq!(response["completed_at"], Value::Null);
    assert_eq!(response["output"][0]["status"], "incomplete");
    assert!(response["conversation_id"].is_null());
    let path = format!(
        "{RESPONSES}/{}",
        response["id"].as_str().ok_or("no response id")?
    );
    assert_eq!(
        fixture.send(Method::GET, &path, Some(OWNER), None).await?.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(fixture.counts().await?, before);
    assert_eq!(response_count(fixture).await?, persisted_before);
    let before = fixture.counts().await?;
    let persisted_before = response_count(fixture).await?;
    let (status, unstored) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":AGENT,"input":"Explicit no-store prompt.","store":false
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{unstored}");
    assert_eq!(unstored["store"], false);
    assert!(unstored["conversation_id"].is_null());
    assert_eq!(fixture.counts().await?, before);
    assert_eq!(response_count(fixture).await?, persisted_before);
    let unstored_path = format!(
        "{RESPONSES}/{}",
        unstored["id"].as_str().ok_or("no unstored response id")?
    );
    assert_eq!(
        fixture
            .send(Method::GET, &unstored_path, Some(OWNER), None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, stored_incomplete) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":AGENT,"input":"Second prompt.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{stored_incomplete}");
    assert_eq!(stored_incomplete["status"], "incomplete");
    assert_eq!(
        stored_incomplete["incomplete_details"],
        json!({"reason":"max_output_tokens"})
    );
    assert_eq!(stored_incomplete["completed_at"], Value::Null);
    assert_eq!(stored_incomplete["output"][0]["status"], "incomplete");
    let stored_id = stored_incomplete["id"]
        .as_str()
        .ok_or("missing stored response id")?;
    let stored_path = format!("{RESPONSES}/{stored_id}");
    assert_eq!(
        fixture
            .send(Method::GET, &stored_path, Some(OWNER), None)
            .await?,
        (StatusCode::OK, stored_incomplete.clone())
    );
    let stored_content: Value =
        sqlx::query_scalar("SELECT content::jsonb FROM public.scarlett_messages WHERE id=$1")
            .bind(stored_id)
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(
        stored_content["metadata"]["scarlett"]["response"]["status"],
        "incomplete"
    );
    assert_eq!(
        stored_content["metadata"]["scarlett"]["response"]["incompleteDetails"],
        json!({"reason":"max_output_tokens"})
    );
    assert_eq!(
        stored_content["metadata"]["scarlett"]["response"]["outputItems"][0]["status"],
        "incomplete"
    );
    assert_eq!(
        fixture
            .send(Method::DELETE, &stored_path, Some(OWNER), None)
            .await?
            .0,
        StatusCode::OK
    );
    assert_eq!(fixture.counts().await?, (before.0 + 1, before.1 + 1));
    assert_eq!(response_count(fixture).await?, persisted_before);
    let (status, bare_incomplete) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":AGENT,"input":"Bare incomplete prompt.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{bare_incomplete}");
    assert_eq!(bare_incomplete["status"], "incomplete");
    assert_eq!(bare_incomplete["incomplete_details"], Value::Null);
    assert_eq!(bare_incomplete["completed_at"], Value::Null);
    assert_eq!(bare_incomplete["output"][0]["status"], "incomplete");
    let bare_id = bare_incomplete["id"]
        .as_str()
        .ok_or("missing bare incomplete id")?;
    let bare_path = format!("{RESPONSES}/{bare_id}");
    assert_eq!(
        fixture
            .send(Method::GET, &bare_path, Some(OWNER), None)
            .await?,
        (StatusCode::OK, bare_incomplete.clone())
    );
    let bare_content: Value =
        sqlx::query_scalar("SELECT content::jsonb FROM public.scarlett_messages WHERE id=$1")
            .bind(bare_id)
            .fetch_one(&fixture.pool)
            .await?;
    let stored_metadata = &bare_content["metadata"]["scarlett"]["response"];
    assert_eq!(stored_metadata["status"], "incomplete");
    assert!(stored_metadata.get("incompleteDetails").is_none());
    assert_eq!(stored_metadata["outputItems"][0]["status"], "incomplete");
    assert_eq!(
        fixture
            .send(Method::DELETE, &bare_path, Some(OWNER), None)
            .await?
            .0,
        StatusCode::OK
    );
    assert_eq!(fixture.counts().await?, (before.0 + 2, before.1 + 2));
    assert_eq!(response_count(fixture).await?, persisted_before);
    let (status, refusal) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":AGENT,"input":"Refusal only prompt.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{refusal}");
    assert_eq!(refusal["status"], "completed");
    assert_eq!(
        refusal["output"][0]["content"],
        json!([{
            "type":"refusal","refusal":"I cannot help with that request."
        }])
    );
    let refusal_id = refusal["id"]
        .as_str()
        .ok_or("missing refusal response id")?;
    let refusal_path = format!("{RESPONSES}/{refusal_id}");
    assert_eq!(
        fixture
            .send(Method::GET, &refusal_path, Some(OWNER), None)
            .await?,
        (StatusCode::OK, refusal.clone())
    );
    let refusal_content: Value =
        sqlx::query_scalar("SELECT content::jsonb FROM public.scarlett_messages WHERE id=$1")
            .bind(refusal_id)
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(
        refusal_content["parts"],
        json!([{
            "type":"text","text":"I cannot help with that request."
        }])
    );
    assert_eq!(
        refusal_content["metadata"]["scarlett"]["response"]["refusal"],
        true
    );
    assert_eq!(
        fixture
            .send(Method::DELETE, &refusal_path, Some(OWNER), None)
            .await?
            .0,
        StatusCode::OK
    );
    let retained = (before.0 + 3, before.1 + 3);
    assert_eq!(fixture.counts().await?, retained);
    assert_eq!(response_count(fixture).await?, persisted_before);
    sqlx::query("ALTER TABLE public.scarlett_messages ADD CONSTRAINT reject_assistant CHECK (role <> 'assistant')")
        .execute(&fixture.pool).await?;
    let (status, _) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":AGENT,"input":"Rollback prompt.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(fixture.counts().await?, retained);
    let (status, error) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":AGENT,"input":"Provider failure.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(error, json!({"error":"Model provider returned HTTP 503"}));
    let (status, error) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":AGENT,"input":"Unexpected tool.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(
        error,
        json!({"error":"Invalid or unsupported text response from model provider"})
    );
    assert_eq!(fixture.counts().await?, retained);
    sqlx::query("ALTER TABLE public.scarlett_messages DROP CONSTRAINT reject_assistant")
        .execute(&fixture.pool)
        .await?;
    Ok(())
}

async fn check_json_object(fixture: &Fixture) -> TestResult {
    fixture.seed(config("json-object-agent")).await?;
    let agent = "json-object-agent";
    let (status, response) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":agent,"input":"JSON object prompt.","text":{"format":{"type":"json_object"}},"store":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], json!({"format":{"type":"json_object"}}));
    assert_eq!(response["status"], "completed");
    assert_eq!(
        response["output"][0]["content"][0]["text"],
        json!("{\"verdict\":\"ready\",\"count\":7}")
    );
    let anchor_id = response["id"]
        .as_str()
        .ok_or("json_object anchor missing")?;
    let content: Value =
        sqlx::query_scalar("SELECT content::jsonb FROM public.scarlett_messages WHERE id=$1")
            .bind(anchor_id)
            .fetch_one(&fixture.pool)
            .await?;
    assert_eq!(
        content["parts"],
        json!([{"type":"text","text":"{\"verdict\":\"ready\",\"count\":7}"}])
    );
    let metadata = &content["metadata"]["scarlett"]["response"];
    assert_eq!(metadata["text"], json!({"format":{"type":"json_object"}}));
    assert_eq!(metadata["agentId"], agent);
    assert_eq!(metadata["store"], true);

    let (status, response) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":agent,"input":"Broken JSON.","text":{"format":{"type":"json_object"}},"store":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], json!({"format":{"type":"json_object"}}));
    assert_eq!(
        response["output"][0]["content"][0]["text"],
        json!("this is not json at all")
    );

    let (status, response) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":agent,"input":"Stripped JSON.","text":{"format":{"type":"json_object","junk":"format"},"junk":"text"},"store":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], json!({"format":{"type":"json_object"}}));
    assert_eq!(
        response["output"][0]["content"][0]["text"],
        json!("{\"stripped\":true}")
    );
    let id = response["id"]
        .as_str()
        .ok_or("missing stored response id")?;
    assert_eq!(
        fixture
            .send(Method::GET, &format!("{RESPONSES}/{id}"), Some(OWNER), None)
            .await?,
        (StatusCode::OK, response)
    );

    let (status, response) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":agent,"input":"Inline JSON.","text":{"format":{"type":"json_object"}}
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert!(response["conversation_id"].is_null());
    assert_eq!(response["text"], json!({"format":{"type":"json_object"}}));
    assert_eq!(
        response["output"][0]["content"][0]["text"],
        json!("{\"inline\":1}")
    );
    Ok(())
}

async fn publish_prompt_fixture(fixture: &Fixture) -> TestResult {
    let (status, created) = fixture.send(Method::POST, BLOCKS, None, Some(json!({
        "id":"published-block","name":"Published block","content":"Published in {{city}}; unknown={{unknown}}.",
        "metadata":{"tag":"kept"},
        "rules":{"operator":"AND","conditions":[
            {"field":"city","operator":"equals","value":"  MONTRÉAL  "},
            {"operator":"OR","conditions":[{"field":"count","operator":"greater_than","value":4},
                {"field":"count","operator":"less_than","value":0}]}
        ]}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(
        created["metadata"],
        json!({"tag":"kept","scarlett.resourceId":"local"})
    );
    let v1 = created["resolvedVersionId"]
        .as_str()
        .ok_or("no prompt version")?;
    let (status, patched) = fixture.send(Method::PATCH, &format!("{BLOCKS}/published-block"), None, Some(json!({
        "content":"DRAFT must not reach the provider", "rules":{"operator":"OR","conditions":[]},
        "metadata":{"edited":true}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{patched}");
    assert!(patched["activeVersionId"].is_null());
    assert_ne!(patched["resolvedVersionId"], v1);
    assert_eq!(patched["hasDraft"], true);
    assert_eq!(
        patched["metadata"],
        json!({"tag":"kept","edited":true,"scarlett.resourceId":"local"})
    );
    let activate = format!("{BLOCKS}/published-block/versions/{v1}/activate");
    let (status, result) = fixture
        .send(Method::POST, &activate, None, Some(json!({})))
        .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["activeVersionId"], v1);
    for id in ["draft-one", "draft-two"] {
        let (status, draft) = fixture
            .send(
                Method::POST,
                BLOCKS,
                None,
                Some(json!({
                    "id":id,"name":"Unpublished block","content":"Draft"
                })),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{draft}");
        assert_eq!(draft["status"], "draft");
    }
    Ok(())
}

async fn run_composed(
    fixture: &Fixture,
    id: &str,
    context: &Value,
) -> TestResult<[(StatusCode, Value); 2]> {
    let responses = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "agent_id":id,"input":"Compose via Responses.","requestContext":context
            })),
        )
        .await?;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("requestContext", r#"{"city":"Montréal"}"#)
        .finish();
    let generate = fixture
        .send(
            Method::POST,
            &format!("/api/agents/{id}/generate?{query}"),
            None,
            Some(json!({
                "messages":"Compose via generate.","requestContext":context
            })),
        )
        .await?;
    Ok([responses, generate])
}

async fn check_prompt_scope_reads(fixture: &Fixture) -> TestResult {
    let mut versions = Vec::new();
    for (scope, id, metadata_scope) in [
        ("scope-a", "scope-a-block", "spoofed-scope"),
        ("scope-b", "scope-b-block", "scope-b"),
    ] {
        let (status, created) = fixture
            .send(
                Method::POST,
                BLOCKS,
                Some(scope),
                Some(json!({
                    "id":id,"name":"Scoped block","content":format!("Owned by {scope}"),
                    "metadata":{"scarlett.resourceId":metadata_scope,"tag":scope}
                })),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(created["metadata"]["scarlett.resourceId"], scope);
        let version = created["resolvedVersionId"]
            .as_str()
            .ok_or("missing scoped version")?;
        let restored_id = if scope == "scope-b" {
            let item = format!("{BLOCKS}/{id}");
            let restore = format!("{item}/versions/{version}/restore");
            let edit = json!({"content":"Edited within scope-b"});
            let (status, foreign_edit) = fixture
                .send(Method::PATCH, &item, Some("scope-a"), Some(edit.clone()))
                .await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_edit}");
            let (status, draft) = fixture
                .send(Method::PATCH, &item, Some(scope), Some(edit))
                .await?;
            assert_eq!(status, StatusCode::OK, "{draft}");
            assert_eq!(draft["metadata"]["scarlett.resourceId"], "scope-b");
            assert_eq!(draft["content"], "Edited within scope-b");
            let (status, foreign_restore) = fixture
                .send(Method::POST, &restore, Some("scope-a"), Some(json!({})))
                .await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{foreign_restore}");
            let (status, restored) = fixture
                .send(Method::POST, &restore, Some(scope), Some(json!({})))
                .await?;
            assert_eq!(status, StatusCode::OK, "{restored}");
            assert_eq!(restored["content"], "Owned by scope-b");
            Some(
                restored["id"]
                    .as_str()
                    .ok_or("missing restored version")?
                    .to_owned(),
            )
        } else {
            None
        };
        let activate = format!("{BLOCKS}/{id}/versions/{version}/activate");
        let (status, result) = fixture
            .send(Method::POST, &activate, Some(scope), Some(json!({})))
            .await?;
        assert_eq!(status, StatusCode::OK, "{result}");
        versions.push((scope, id, version.to_owned(), restored_id));
    }

    let (status, list_a) = fixture
        .send(Method::GET, BLOCKS, Some("scope-a"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{list_a}");
    assert_eq!(list_a["total"], 1);
    assert_eq!(list_a["promptBlocks"].as_array().map(Vec::len), Some(1));
    assert_eq!(list_a["promptBlocks"][0]["id"], "scope-a-block");
    let (status, list_b) = fixture
        .send(Method::GET, BLOCKS, Some("scope-b"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{list_b}");
    assert_eq!(list_b["total"], 1);
    assert_eq!(list_b["promptBlocks"][0]["id"], "scope-b-block");
    let (status, pages) = fixture
        .send(
            Method::GET,
            &format!("{BLOCKS}?page=1&perPage=1"),
            Some("scope-a"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{pages}");
    assert_eq!(pages["total"], 1);
    assert_eq!(pages["promptBlocks"], json!([]));
    assert_eq!(pages["hasMore"], false);

    let (_, id_b, version_b, restored_id) = versions.get(1).ok_or("missing scope-b fixture")?;
    let item_b = format!("{BLOCKS}/{id_b}");
    assert_eq!(
        fixture
            .send(Method::GET, &item_b, Some("scope-a"), None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, owned_item) = fixture
        .send(Method::GET, &item_b, Some("scope-b"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{owned_item}");
    assert_eq!(owned_item["content"], "Owned by scope-b");
    let version_list_b = format!("{item_b}/versions");
    assert_eq!(
        fixture
            .send(Method::GET, &version_list_b, Some("scope-a"), None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, owned_versions) = fixture
        .send(Method::GET, &version_list_b, Some("scope-b"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{owned_versions}");
    assert_eq!(owned_versions["total"], 3);
    let restored_id = restored_id
        .as_deref()
        .ok_or("missing scope-b restored version")?;
    assert_eq!(owned_versions["versions"][0]["id"], restored_id);
    assert_eq!(
        owned_versions["versions"][1]["content"],
        "Edited within scope-b"
    );
    assert_eq!(owned_versions["versions"][2]["id"], version_b.as_str());
    let version_b_path = format!("{version_list_b}/{version_b}");
    assert_eq!(
        fixture
            .send(Method::GET, &version_b_path, Some("scope-a"), None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, owned_version) = fixture
        .send(Method::GET, &version_b_path, Some("scope-b"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{owned_version}");
    assert_eq!(owned_version["content"], "Owned by scope-b");
    let compare_b_path = format!("{version_list_b}/compare?from={version_b}&to={version_b}");
    assert_eq!(
        fixture
            .send(Method::GET, &compare_b_path, Some("scope-a"), None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, compared) = fixture
        .send(
            Method::GET,
            &format!("{version_list_b}/compare?from={version_b}&to={version_b}"),
            Some("scope-b"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{compared}");
    assert_eq!(compared["diffs"], json!([]));

    assert_eq!(owned_item["resolvedVersionId"], version_b.as_str());
    let activate_restored = format!("{version_list_b}/{restored_id}/activate");
    let (status, activation) = fixture
        .send(
            Method::POST,
            &activate_restored,
            Some("scope-b"),
            Some(json!({})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{activation}");
    let (status, republished) = fixture
        .send(Method::GET, &item_b, Some("scope-b"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{republished}");
    assert_eq!(republished["content"], "Owned by scope-b");
    assert_eq!(republished["metadata"]["scarlett.resourceId"], "scope-b");

    let mut agent = config("scoped-prompt-agent");
    agent["instructions"] = json!([{"type":"prompt_block_ref","id":*id_b}]);
    fixture.seed(agent).await?;
    let (status, composed) = fixture.send(Method::POST, RESPONSES, Some("scope-b"), Some(json!({
        "agent_id":"scoped-prompt-agent","input":"Scoped prompt.","requestContext":{"scarlett__resourceId":"scope-a"}
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{composed}");
    assert_eq!(composed["output"][0]["content"][0]["text"], TEST_REPLY);
    let generate_query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("requestContext", r#"{"scarlett__resourceId":"scope-a"}"#)
        .finish();
    let (status, generated) = fixture
        .send(
            Method::POST,
            &format!("/api/agents/scoped-prompt-agent/generate?{generate_query}"),
            Some("scope-b"),
            Some(json!({
                "messages":"Compose via generate.","requestContext":{"scarlett__resourceId":"scope-a"}
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{generated}");
    assert_eq!(generated["text"], TEST_REPLY);
    let (status, denied) = fixture.send(Method::POST, RESPONSES, Some("scope-a"), Some(json!({
        "agent_id":"scoped-prompt-agent","input":"Foreign scope prompt.","requestContext":{"scarlett__resourceId":"scope-b"}
    }))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{denied}");
    assert_eq!(
        denied["error"],
        "Unable to verify referenced prompt blocks: scope-b-block. Resolve these references and try again."
    );
    let (status, forged) = fixture.send(Method::POST, RESPONSES, None, Some(json!({
        "agent_id":"scoped-prompt-agent","input":"Body scope prompt.","requestContext":{"scarlett__resourceId":"scope-b"}
    }))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{forged}");
    assert_eq!(
        forged["error"],
        "Unable to verify referenced prompt blocks: scope-b-block. Resolve these references and try again."
    );
    let forged_query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("requestContext", r#"{"scarlett__resourceId":"scope-b"}"#)
        .finish();
    let (status, forged_generate) = fixture
        .send(
            Method::POST,
            &format!("/api/agents/scoped-prompt-agent/generate?{forged_query}"),
            None,
            Some(json!({
                "messages":"Forged query scope.","requestContext":{"scarlett__resourceId":"scope-b"}
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{forged_generate}");
    assert_eq!(
        forged_generate["error"],
        "Unable to verify referenced prompt blocks: scope-b-block. Resolve these references and try again."
    );
    let (status, forged_body_generate) = fixture
        .send(
            Method::POST,
            "/api/agents/scoped-prompt-agent/generate",
            None,
            Some(json!({
                "messages":"Forged body scope.","requestContext":{"scarlett__resourceId":"scope-b"}
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{forged_body_generate}");
    assert_eq!(
        forged_body_generate["error"],
        "Unable to verify referenced prompt blocks: scope-b-block. Resolve these references and try again."
    );
    Ok(())
}

async fn check_prompt_composition(fixture: &Fixture) -> TestResult {
    publish_prompt_fixture(fixture).await?;
    check_prompt_scope_reads(fixture).await?;
    let mut agent = config(PROMPT_AGENT);
    agent["instructions"] = json!([
        {"type":"text","content":"Literal {{city}}"},
        "Legacy prose",
        {"type":"prompt_block_ref","id":" published-block ","rules":{"operator":"AND","conditions":[{"field":"tags","operator":"not_exists"}]}},
        {"type":"prompt_block_ref","id":"published-block","rules":{"operator":"AND","conditions":[{"field":"tags","operator":"exists"}]}},
        {"type":"prompt_block_ref","id":"  "},
        {"type":"prompt_block","content":"Inline for {{person.name}}.","rules":{"operator":"AND","conditions":[{"field":"enabled","operator":"equals","value":false}]}},
        {"type":"prompt_block","content":"Spoofed identity.","rules":{"operator":"AND","conditions":[{"field":"scarlett__resourceId","operator":"exists"}]}},
        {"type":"text","content":"Last"}
    ]);
    fixture.seed_older_instructions(agent).await?;
    let mut context = json!({"city":"Montréal","count":5,"person":{"name":"Ada"},"enabled":false,
        "tags":[],"scarlett__resourceId":"not-a-trusted-scope"});
    let (status, response) = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "agent_id":PROMPT_AGENT,"input":"Compose via Responses.","requestContext":context
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["output"][0]["content"][0]["text"], TEST_REPLY);
    context["city"] = json!("wrong body value");
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("requestContext", r#"{"city":"Montréal"}"#)
        .finish();
    let (status, result) = fixture
        .send(
            Method::POST,
            &format!("/api/agents/{PROMPT_AGENT}/generate?{query}"),
            None,
            Some(json!({
                "messages":"Compose via generate.","requestContext":context
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["text"], TEST_REPLY);
    context["city"] = json!("Montréal");
    context["count"] = json!(0);
    let (status, filtered) = fixture
        .send(
            Method::POST,
            RESPONSES,
            None,
            Some(json!({
                "agent_id":PROMPT_AGENT,"input":"Filter via active rule.","requestContext":context
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{filtered}");
    assert_eq!(filtered["output"][0]["content"][0]["text"], TEST_REPLY);
    check_prompt_rejections(fixture).await
}

async fn check_prompt_rejections(fixture: &Fixture) -> TestResult {
    let (status, older_data) = fixture
        .send(
            Method::POST,
            BLOCKS,
            None,
            Some(json!({
                "id":"legacy-unscoped","name":"Legacy block","content":"No trustworthy ownership"
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{older_data}");
    let version = older_data["resolvedVersionId"]
        .as_str()
        .ok_or("no legacy prompt version")?;
    let activate = format!("{BLOCKS}/legacy-unscoped/versions/{version}/activate");
    assert_eq!(
        fixture
            .send(Method::POST, &activate, None, Some(json!({})))
            .await?
            .0,
        StatusCode::OK
    );
    sqlx::query("UPDATE scarlett_prompt_blocks SET metadata=NULL WHERE id='legacy-unscoped'")
        .execute(&fixture.pool)
        .await?;
    assert_eq!(
        fixture.send(Method::GET, BLOCKS, None, None).await?.1["promptBlocks"]
            .as_array()
            .is_some_and(|items| items.iter().all(|item| item["id"] != "legacy-unscoped")),
        true
    );
    assert_eq!(
        fixture
            .send(
                Method::GET,
                &format!("{BLOCKS}/legacy-unscoped"),
                None,
                None
            )
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .send(
                Method::GET,
                &format!("{BLOCKS}/legacy-unscoped/versions"),
                None,
                None
            )
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fixture
            .send(
                Method::GET,
                &format!("{BLOCKS}/legacy-unscoped/versions/{version}"),
                None,
                None
            )
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    let (status, unowned_list) = fixture.send(Method::GET, BLOCKS, None, None).await?;
    assert_eq!(status, StatusCode::OK, "{unowned_list}");
    let listed = unowned_list["promptBlocks"]
        .as_array()
        .ok_or("prompt list missing")?;
    assert_eq!(unowned_list["total"].as_u64(), Some(listed.len() as u64));
    assert!(listed.iter().all(|item| item["id"] != "legacy-unscoped"));
    let (status, denied) = fixture
        .send(
            Method::PATCH,
            &format!("{BLOCKS}/legacy-unscoped"),
            None,
            Some(json!({"metadata":{"tag":"cannot claim"}})),
        )
        .await?;
    assert_eq!(
        (status, denied),
        (
            StatusCode::NOT_FOUND,
            json!({"error":"Stored resource not found"})
        )
    );
    for (id, ids, error) in [
        (
            "prompt-unresolved",
            vec!["draft-one", "missing-b", " legacy-unscoped ", "missing-b"],
            "Unable to verify referenced prompt blocks: missing-b, legacy-unscoped. Resolve these references and try again.",
        ),
        (
            "prompt-unpublished",
            vec!["draft-two", "draft-one", "draft-two"],
            "Unable to use unpublished referenced prompt blocks: draft-two, draft-one. Publish these prompt blocks and try again.",
        ),
    ] {
        let mut agent = config(id);
        agent["instructions"] = json!(
            ids.iter()
                .map(|id| json!({"type":"prompt_block_ref","id":id}))
                .collect::<Vec<_>>()
        );
        fixture.seed(agent).await?;
        for result in run_composed(fixture, id, &json!({})).await? {
            assert_eq!(result, (StatusCode::BAD_REQUEST, json!({"error":error})));
        }
    }
    let mut deep = json!({"operator":"AND","conditions":[{"field":"enabled","operator":"exists"}]});
    for _ in 0..3 {
        deep = json!({"operator":"AND","conditions":[deep]});
    }
    let mut agent = config("prompt-over-budget");
    agent["instructions"] = json!([{"type":"prompt_block","content":"Never sent","rules":deep}]);
    fixture.seed_older_instructions(agent).await?;
    let mut agent = config("prompt-over-output");
    agent["instructions"] = json!([{"type":"prompt_block","content":"{{word}}".repeat(12)}]);
    fixture.seed(agent).await?;
    for (id, context) in [
        ("prompt-over-budget", json!({})),
        (PROMPT_AGENT, json!({"city":"x".repeat(16_385)})),
        ("prompt-over-output", json!({"word":"x".repeat(12_000)})),
    ] {
        for result in run_composed(fixture, id, &context).await? {
            assert_eq!(
                result,
                (
                    StatusCode::BAD_REQUEST,
                    json!({"error":"Prompt block composition exceeds the native execution budget"})
                )
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn prompt_composition_and_validation_are_project_scoped() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    crate::fresh_schema::ensure_public_schema(&mut *pool.acquire().await?).await?;
    crate::units::stored_resources::ensure_schema(&pool).await?;
    let project = super::stored_resources::test_support::PROJECT;
    let other = super::stored_resources::test_support::OTHER_PROJECT;
    let block = "project-scoped-composition-block";
    let version = "project-scoped-composition-version";
    sqlx::query(
        r#"INSERT INTO scarlett_prompt_blocks
           (id,status,"activeVersionId",metadata,"organizationId","projectId","createdAt","updatedAt")
           VALUES ($1,'published',$2,$3,'local',$4,now(),now())"#,
    )
    .bind(block)
    .bind(version)
    .bind(json!({super::responses::compose::SCOPE_KEY:"local"}))
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO scarlett_prompt_block_versions
           (id,"blockId","versionNumber",name,content,"createdAt")
           VALUES ($1,$2,1,'Project block','Project {{city}}',now())"#,
    )
    .bind(version)
    .bind(block)
    .execute(&pool)
    .await?;
    let blocks = json!([{"type":"prompt_block_ref","id":block}]);
    super::responses::compose::check_references(
        &pool,
        blocks.as_array().ok_or("prompt references missing")?,
        "local",
        Some("local"),
        Some(project),
    )
    .await?;
    let mut instructions = blocks;
    super::responses::compose::resolve(
        &pool,
        &mut instructions,
        super::responses::compose::Inputs {
            scope: "local",
            organization: "local",
            project,
            body: Some(&json!({"city":"Montréal"})),
            query: None,
        },
    )
    .await?;
    assert_eq!(instructions, "Project Montréal");
    let error = super::responses::compose::check_references(
        &pool,
        json!([{"type":"prompt_block_ref","id":block}])
            .as_array()
            .ok_or("prompt references missing")?,
        "local",
        Some("local"),
        Some(other),
    )
    .await
    .expect_err("foreign project reference must be rejected");
    assert!(matches!(
        error,
        super::responses::compose::Error::Missing(ids)
            if ids == block
    ));
    let mut instructions = json!([{"type":"prompt_block_ref","id":block}]);
    let error = super::responses::compose::resolve(
        &pool,
        &mut instructions,
        super::responses::compose::Inputs {
            scope: "local",
            organization: "local",
            project: other,
            body: Some(&json!({"city":"Montréal"})),
            query: None,
        },
    )
    .await
    .expect_err("foreign project composition must be rejected");
    assert!(matches!(
        error,
        super::responses::compose::Error::Missing(ids)
            if ids == block
    ));
    Ok(())
}

async fn check_access_race(fixture: &Fixture) -> TestResult {
    let before = fixture.counts().await?;
    let responses_before = response_count(fixture).await?;
    let (status, body) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":AGENT,"input":"Publication race.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(fixture.counts().await?, before);
    assert_eq!(response_count(fixture).await?, responses_before);
    Ok(())
}

async fn child(url: &str) -> TestResult {
    let fixture = Fixture::start(url).await?;
    fixture.seed(config(AGENT)).await?;
    check_rejections(&fixture).await?;
    check_upstream_passthrough_and_memory(&fixture).await?;
    check_lifecycle(&fixture).await?;
    check_no_store_and_failure(&fixture).await?;
    lineage::check_response_lineage(&fixture).await?;
    lineage::check_inflight_deletion(&fixture).await?;
    check_prompt_composition(&fixture).await?;
    check_access_race(&fixture).await?;
    check_remote_authentication(&fixture).await?;
    check_json_object(&fixture).await?;
    check_json_schema(&fixture).await?;
    check_disabled_tools(&fixture).await?;
    check_persisted_completion(&fixture).await
}

async fn check_remote_authentication(fixture: &Fixture) -> TestResult {
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::GET)
        .uri(format!("{RESPONSES}/msg_remote"))
        .header("origin", "http://localhost")
        .header(header::HOST, "localhost")
        .header("x-scarlett-project", PROJECT)
        .body(Body::empty())?;
    request
        .extensions_mut()
        .insert(crate::connection_metadata::ConnectionMetadata::new(
            std::net::SocketAddr::from(([192, 0, 2, 1], 12345)),
            std::net::SocketAddr::from(([127, 0, 0, 1], 4111)),
        ));
    let response =
        tokio::time::timeout(REQUEST_TIMEOUT, fixture.router.clone().oneshot(request)).await??;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    Ok(())
}

async fn check_persisted_completion(fixture: &Fixture) -> TestResult {
    let agent = "mounted-completion-agent";
    let (status, created) = fixture
        .send(Method::POST, AGENTS, None, Some(config(agent)))
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let version = created["resolvedVersionId"]
        .as_str()
        .ok_or("no published version")?;
    let (status, response) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":agent,"input":"Persist partial completion.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    let id = response["id"].as_str().ok_or("no stored response id")?;

    let (status, updated) = fixture
        .send(
            Method::PATCH,
            &format!("{AGENTS}/{agent}"),
            None,
            Some(json!({"instructions":"Instructions after execution.","autoPublish":true})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_ne!(
        updated["activeVersionId"]
            .as_str()
            .ok_or("no new active version")?,
        version
    );

    let (status, stored) = fixture
        .send(Method::GET, &format!("{RESPONSES}/{id}"), Some(OWNER), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["status"], "incomplete");
    assert_eq!(
        stored["incomplete_details"],
        json!({"reason":"max_output_tokens"})
    );
    assert_eq!(
        stored["output"],
        json!([{"id":id,"type":"message","role":"assistant","status":"completed",
        "content":[{"type":"output_text","text":"Partial answer.","annotations":[],"logprobs":[]}]}])
    );
    assert_eq!(
        stored["usage"],
        json!({"input_tokens":73,"output_tokens":19,"total_tokens":92,
        "input_tokens_details":{"cached_tokens":32},"output_tokens_details":{"reasoning_tokens":7}})
    );
    assert_eq!(stored["model"], "openai/gpt-4o-mini-2024-07-18");
    assert_eq!(stored["created_at"], 1_783_515_101);
    assert_eq!(stored.get("completed_at"), Some(&Value::Null));
    assert!(stored.get("agentVersion").is_none());
    assert_eq!(stored, response);

    let stored_version: Option<String> = sqlx::query_scalar(
        "SELECT content::jsonb #>> '{metadata,scarlett,response,agentVersion}' FROM public.scarlett_messages WHERE id=$1",
    ).bind(id).fetch_one(&fixture.pool).await?;
    assert_eq!(stored_version.as_deref(), Some(version));
    Ok(())
}

async fn check_disabled_tools(fixture: &Fixture) -> TestResult {
    let agent = "mounted-disabled-tools";
    let mut config = config(agent);
    config["tools"] = json!({"list-available-agents":{}});
    config["defaultOptions"] = json!({"toolChoice":"none"});
    fixture.seed(config).await?;
    let (status, body) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":agent,"input":"Tools disabled."
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["output"][0]["content"][0]["text"], TEST_REPLY);
    assert_eq!(body["tools"], json!([]));

    let before = fixture.counts().await?;
    let (status, body) = fixture
        .send(
            Method::POST,
            RESPONSES,
            Some(OWNER),
            Some(json!({
                "agent_id":agent,"input":"Unexpected disabled tool.","store":true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(fixture.counts().await?, before);

    let (status, body) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":agent,"input":[{"type":"function_call_output","call_id":"fake","output":"{}"}]
    }))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    Ok(())
}

async fn check_stored_format(
    fixture: &Fixture,
    response: &Value,
    agent: &str,
    format: &Value,
) -> TestResult {
    let id = response["id"]
        .as_str()
        .ok_or("missing stored response id")?;
    let content: Value =
        sqlx::query_scalar("SELECT content::jsonb FROM public.scarlett_messages WHERE id=$1")
            .bind(id)
            .fetch_one(&fixture.pool)
            .await?;
    let metadata = &content["metadata"]["scarlett"]["response"];
    assert_eq!(metadata["text"], json!({"format":format}));
    assert_eq!(metadata["agentId"], agent);
    assert_eq!(metadata["store"], true);
    Ok(())
}

async fn check_json_schema(fixture: &Fixture) -> TestResult {
    fixture.seed(config("json-schema-agent")).await?;
    let agent = "json-schema-agent";

    let strict_format = json!({"type":"json_schema","name":"verdict","description":"A verdict.",
        "schema":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"]},"strict":true});
    let (status, response) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":agent,"input":"Strict schema prompt.","text":{"format":strict_format},"store":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], json!({"format":strict_format}));
    assert_eq!(
        response["output"][0]["content"][0]["text"],
        json!("{\"ok\":true}")
    );
    check_stored_format(fixture, &response, agent, &strict_format).await?;

    let freeform_format = json!({"type":"json_schema","name":"freeform",
        "schema":{"type":"object","additionalProperties":true}});
    let (status, response) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":agent,"input":"Freeform schema prompt.","text":{"format":freeform_format},"store":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], json!({"format":freeform_format}));
    check_stored_format(fixture, &response, agent, &freeform_format).await?;

    let lax_format = json!({"type":"json_schema","name":"lax","strict":false,
        "schema":{"type":"object","properties":{"n":{"type":"integer"}}}});
    let (status, response) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":agent,"input":"Lax schema prompt.","text":{"format":lax_format},"store":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], json!({"format":lax_format}));
    check_stored_format(fixture, &response, agent, &lax_format).await?;

    let implicit_format = json!({"type":"json_schema","name":"implicit",
        "schema":{"type":"object","properties":{"v":{"type":"string"}},"required":["v"]}});
    let (status, response) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":agent,"input":"Implicit schema prompt.","text":{"format":implicit_format},"store":true
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["text"], json!({"format":implicit_format}));
    assert_eq!(response["text"]["format"].get("strict"), None);
    check_stored_format(fixture, &response, agent, &implicit_format).await?;

    let mut deep = json!({"type":"string"});
    for _ in 0..66 {
        deep = json!({"type":"array","items":deep});
    }
    let (status, error) = fixture.send(Method::POST, RESPONSES, Some(OWNER), Some(json!({
        "agent_id":agent,"input":"Deep schema.","text":{"format":{"type":"json_schema","name":"deep","schema":deep}}
    }))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
    assert_eq!(error["issues"][0]["field"], json!("text.format.schema"));
    assert_eq!(
        error["issues"][0]["message"],
        json!("schema nesting exceeds the supported depth of 64")
    );

    for (format, field, message) in [
        (
            json!({"type":"json_schema","schema":{"type":"object"}}),
            "text.format.name",
            "Expected a string",
        ),
        (
            json!({"type":"json_schema","name":"n","schema":5}),
            "text.format.schema",
            "Expected an object",
        ),
        (
            json!({"type":"json_schema","name":"n","schema":{"type":"object"},"strict":"yes"}),
            "text.format.strict",
            "Expected a boolean",
        ),
        (
            json!({"type":"json_schema","name":"n","schema":{"type":"object"},"description":7}),
            "text.format.description",
            "Expected a string",
        ),
        (
            json!({"type":"json_schema","name":"n","schema":{"type":"object","properties":{"a":{"oneOf":[{"type":"string"},{"type":"integer"}]}}}}),
            "text.format.schema",
            "Cannot flatten oneOf for OpenAI strict mode; use anyOf instead",
        ),
    ] {
        let (status, error) = fixture
            .send(
                Method::POST,
                RESPONSES,
                Some(OWNER),
                Some(json!({
                    "agent_id":agent,"input":"Bad schema.","text":{"format":format}
                })),
            )
            .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{error}");
        assert_eq!(error["issues"][0]["field"], json!(field), "{error}");
        assert_eq!(error["issues"][0]["message"], json!(message), "{error}");
    }
    Ok(())
}

fn provider(captured: Captured, pool: sqlx::PgPool) -> Router {
    Router::new().route("/v1/responses", post(move |headers: HeaderMap, Json(body): Json<Value>| {
        let captured = Arc::clone(&captured);
        let pool = pool.clone();
        async move {
            let prompt: Option<String> = body["input"].as_array().and_then(|input| input.last())
                .and_then(|message| message.pointer("/content/0/text")).and_then(Value::as_str)
                .map(str::to_owned);
            let prompt_ref = prompt.as_deref();
            let persisted_partial = prompt_ref == Some("Persist partial completion.");
            let (status, incomplete_details) = if persisted_partial || prompt_ref == Some("Second prompt.") {
                ("incomplete", Some(json!({"reason":"max_output_tokens"})))
            } else if prompt_ref == Some("Bare incomplete prompt.") {
                ("incomplete", None)
            } else {
                ("completed", None)
            };
            let fail = prompt_ref == Some("Provider failure.");
            let tool = match prompt_ref {
                Some("Unexpected disabled tool.") => Some("list-available-agents"),
                Some("Unexpected tool.") => Some("unexpected"),
                _ => None,
            };
            let revoke_access = prompt_ref == Some("Publication race.");
            let delete_inflight_parent = prompt_ref == Some("Delete during provider call.");
            let content = match prompt_ref {
                Some("Refusal only prompt.") => json!([{"type":"refusal","refusal":"I cannot help with that request."}]),
                Some("JSON object prompt.") => json!([{"type":"output_text","text":"{\"verdict\":\"ready\",\"count\":7}"}]),
                Some("Broken JSON.") => json!([{"type":"output_text","text":"this is not json at all"}]),
                Some("Stripped JSON.") => json!([{"type":"output_text","text":"{\"stripped\":true}"}]),
                Some("Inline JSON.") => json!([{"type":"output_text","text":"{\"inline\":1}"}]),
                Some("Strict schema prompt.") => json!([{"type":"output_text","text":"{\"ok\":true}"}]),
                Some("Freeform schema prompt.") => json!([{"type":"output_text","text":"{\"freeform\":true}"}]),
                Some("Lax schema prompt.") => json!([{"type":"output_text","text":"{\"n\":42}"}]),
                Some("Implicit schema prompt.") => json!([{"type":"output_text","text":"{\"v\":\"hello\"}"}]),
                Some("Persist partial completion.") => json!([{"type":"output_text","text":"Partial answer."}]),
                Some("Compose via generate.") => json!([{"type":"output_text","text":TEST_REPLY}]),
                _ => json!([{"type":"output_text","text":"Result from "},{"type":"output_text","text":"the owned loopback provider."}]),
            };
            captured.lock().expect("capture lock").push((headers, body));
            if delete_inflight_parent {
                let parent: String = sqlx::query_scalar(
                    r#"SELECT response.response_id FROM public.scarlett_responses response
                       JOIN public.scarlett_messages prompt ON prompt.thread_id=response.conversation_id
                         AND prompt.role='user'
                       WHERE response.agent_id=$1
                         AND prompt.content::jsonb #>> '{parts,0,text}'=$2
                       LIMIT 1"#,
                ).bind(AGENT).bind("In-flight root.").fetch_one(&pool).await
                    .expect("in-flight parent is present before provider response");
                let deleted = sqlx::query("DELETE FROM public.scarlett_messages WHERE id=$1")
                    .bind(parent).execute(&pool).await
                    .expect("provider removes parent response during request");
                assert_eq!(deleted.rows_affected(), 1);
            }
            if fail {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if let Some(name) = tool {
                return Json(json!({"id":UPSTREAM_ID,"status":"completed","output":[{
                    "id":"fc_fixture","type":"function_call","name":name,"call_id":"call_fixture","arguments":"{}"
                }]})).into_response();
            }
            if revoke_access {
                sqlx::query("ALTER TABLE public.scarlett_messages DROP CONSTRAINT IF EXISTS reject_assistant")
                    .execute(&pool).await.expect("remove test-only constraint");
                sqlx::query("UPDATE public.scarlett_agents SET visibility='private' WHERE id=$1")
                    .bind(AGENT).execute(&pool).await.expect("make agent private mid-run");
            }
            let mut response = json!({"id":UPSTREAM_ID,"status":status,"usage":{
                "input_tokens":41,"output_tokens":8,"total_tokens":49},"output":[{
                "id":"msg_upstream_other_id","type":"message","role":"assistant","content":content}]});
            if let Some(details) = incomplete_details {
                response["incomplete_details"] = details;
            }
            match prompt_ref {
                Some("First prompt.") => {
                    response["created_at"] = json!(1_783_515_101);
                    response["completed_at"] = json!(1_783_515_103);
                }
                Some("Persist partial completion.") => {
                    response["model"] = json!("gpt-4o-mini-2024-07-18");
                    response["created_at"] = json!(1_783_515_101);
                    response["output"][0]["status"] = json!("completed");
                    response["usage"] = json!({"input_tokens":73,"output_tokens":19,"total_tokens":92,
                        "input_tokens_details":{"cached_tokens":32},"output_tokens_details":{"reasoning_tokens":7}});
                }
                Some("Second prompt.") => {
                    response["output"][0]["status"] = json!("incomplete");
                    response["usage"] = json!({"input_tokens":41,"output_tokens":8});
                }
                _ => {}
            }
            Json(response).into_response()
        }
    }))
}

fn assert_provider_calls(captured: &Captured) {
    let requests = captured.lock().expect("capture lock");
    assert_eq!(
        requests.len(),
        40,
        "all requests that reach a provider use the real loopback fixture"
    );
    for ((headers, body), (model, instructions, prompt, json_object, wire_format)) in requests.iter().zip([
        (MODEL, CONFIGURED_INSTRUCTIONS, "Hi", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Hi", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Hi", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Hi", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Hi", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Stream please.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "First prompt.", false, None),
        ("gpt-4.1-mini", "Override tone.", "Second prompt.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Explicit no-store prompt.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Second prompt.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Bare incomplete prompt.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Refusal only prompt.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Rollback prompt.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Provider failure.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Unexpected tool.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Lineage root.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Lineage child.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Lineage branch.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Private lineage root.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "In-flight root.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Delete during provider call.", false, None),
        (MODEL, "Owned by scope-b", "Scoped prompt.", false, None),
        (MODEL, "Owned by scope-b", "Compose via generate.", false, None),
        (MODEL, COMPOSED_INSTRUCTIONS, "Compose via Responses.", false, None),
        (MODEL, COMPOSED_INSTRUCTIONS, "Compose via generate.", false, None),
        (MODEL, FILTERED_INSTRUCTIONS, "Filter via active rule.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Publication race.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "JSON object prompt.", true, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Broken JSON.", true, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Stripped JSON.", true, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Inline JSON.", true, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Strict schema prompt.", false, Some(json!({"type":"json_schema","strict":true,"name":"verdict","description":"A verdict.","schema":{"type":"object","properties":{"ok":{"type":"boolean"}},"required":["ok"],"additionalProperties":false}}))),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Freeform schema prompt.", false, Some(json!({"type":"json_schema","strict":false,"name":"freeform","schema":{"type":"object","additionalProperties":true}}))),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Lax schema prompt.", false, Some(json!({"type":"json_schema","strict":false,"name":"lax","schema":{"type":"object","properties":{"n":{"type":"integer"}}}}))),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Implicit schema prompt.", false, Some(json!({"type":"json_schema","strict":true,"name":"implicit","schema":{"type":"object","properties":{"v":{"type":"string"}},"required":["v"],"additionalProperties":false}}))),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Tools disabled.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Unexpected disabled tool.", false, None),
        (MODEL, CONFIGURED_INSTRUCTIONS, "Persist partial completion.", false, None),
    ]) {
        assert_eq!(headers[header::AUTHORIZATION], "Bearer responses-test-key");
        assert_eq!(body["model"], model);
        if matches!(prompt, "Hi" | "" | "Stream please.") {
            continue;
        }
        assert!(body.get("tools").is_none());
        if matches!(prompt, "Tools disabled." | "Unexpected disabled tool.") {
            assert_eq!(body["tool_choice"], "none");
        } else {
            assert!(body.get("tool_choice").is_none());
        }
        if prompt != "Compose via generate." {
            assert_eq!(body["store"], false);
        }
        assert_ne!(body["stream"], true);
        match wire_format {
            Some(expected) => assert_eq!(body["text"]["format"], expected, "json_schema wire format mismatch for {prompt}"),
            None => assert!(body.get("text").is_none(), "non-schema mode must not put text.format on the wire"),
        }
        let turns = body["input"].as_array().expect("provider input messages");
        let expected_system = if json_object {
            format!("{instructions}\n\n{JSON_OBJECT_INJECTION}")
        } else {
            instructions.to_string()
        };
        assert_eq!(turns[0], json!({"role":"system","content":expected_system}));
        assert_eq!(turns.last(), Some(&json!({"role":"user","content":[{"type":"input_text","text":prompt}]})));
        if prompt == "First prompt." {
            assert_eq!(turns[1], json!({"role":"system","content":"Context."}));
        }
        if prompt == "Explicit no-store prompt." {
            assert_eq!(body["store"], false);
        }
        if prompt == "First prompt." {
            assert_wire_message(&turns[2], "user", prompt);
        }
        match prompt {
            "Lineage root." => assert_wire_history(body, &[("user", "Lineage root.")]),
            "Private lineage root." => assert_wire_history(body, &[("user", "Private lineage root.")]),
            "In-flight root." => assert_wire_history(body, &[("user", "In-flight root.")]),
            "Lineage child." => assert_wire_history(body, &[
                ("user", "Lineage root."), ("assistant", TEST_REPLY), ("user", "Lineage child.")
            ]),
            "Lineage branch." => assert_wire_history(body, &[
                ("user", "Lineage root."), ("assistant", TEST_REPLY), ("user", "Lineage branch.")
            ]),
            "Delete during provider call." => assert_wire_history(body, &[
                ("user", "In-flight root."), ("assistant", TEST_REPLY), ("user", "Delete during provider call.")
            ]),
            _ => {}
        }
    }
}

#[tokio::test]
async fn mounted_responses_executes_and_persists_native_turn() -> TestResult {
    if let Ok(url) = std::env::var(CHILD) {
        return child(&url).await;
    }
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let db_url = db.url();
    let pool = sqlx::PgPool::connect(&db_url).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let captured = Captured::default();
    let router = provider(Arc::clone(&captured), pool);
    let executable = std::env::current_exe()?;
    let name = module_path!().split_once("::").ok_or("no test module")?.1;
    let mut child = Command::new(executable);
    child
        .args([
            "--exact",
            &format!("{name}::mounted_responses_executes_and_persists_native_turn"),
            "--nocapture",
        ])
        .env_clear()
        .env(CHILD, &db_url)
        .env("OPENAI_API_KEY", "responses-test-key")
        .env("OPENAI_BASE_URL", format!("http://{addr}/v1"))
        .kill_on_drop(true);
    let server = tokio::spawn(async move { axum::serve(listener, router).await });
    let output = tokio::time::timeout(Duration::from_secs(60), child.output()).await;
    server.abort();
    let _ = server.await;
    let output = output??;
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    assert_provider_calls(&captured);
    Ok(())
}
