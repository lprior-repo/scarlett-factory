use super::*;
use axum::{
    Json,
    extract::State,
    response::{IntoResponse, Response},
    routing::post,
};
use std::sync::{Arc, Mutex};

const RESPONSE_ID: &str = "msg_route_evidence";
const THREAD_ID: &str = "route-evidence-thread";
const AGENT_ID: &str = "route-evidence-agent";
const RESPONSE_TEXT: &str = "Seeded mounted response text.";
const PROVIDER_KEY: &str = "response-store-contract-key";
const CREATED_TEXT: &str = "The mounted response contract reached its provider.";

#[derive(Clone)]
struct ProviderState(Arc<Mutex<Vec<Value>>>);

struct LoopbackProvider {
    base: String,
    requests: Arc<Mutex<Vec<Value>>>,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for LoopbackProvider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl LoopbackProvider {
    async fn start() -> TestResult<Self> {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route("/v1/responses", post(provider_response))
            .with_state(ProviderState(Arc::clone(&requests)));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            base,
            requests,
            server,
        })
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().expect("provider capture lock").clone()
    }
}

async fn provider_response(
    State(ProviderState(requests)): State<ProviderState>,
    headers: axum::http::HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    assert_eq!(
        headers[axum::http::header::AUTHORIZATION],
        format!("Bearer {PROVIDER_KEY}")
    );
    requests.lock().expect("provider capture lock").push(body);
    Json(json!({
        "id":"response-store-provider-id",
        "status":"completed",
        "output":[{"id":"response-store-message-id","type":"message","role":"assistant",
            "content":[{"type":"output_text","text":CREATED_TEXT}]}],
        "usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}
    }))
    .into_response()
}

#[tokio::test]
async fn mounted_responses_create_get_and_delete_use_the_production_router() -> TestResult {
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let provider = LoopbackProvider::start().await?;
        super::providerchild::run_with_provider(&provider.base, PROVIDER_KEY).await?;
        let requests = provider.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["model"], "gpt-4o-mini");
        assert_eq!(requests[0]["store"], false);
        assert!(requests[0].to_string().contains("Hell."));
        return Ok(());
    }
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    sqlx::query(
        r#"INSERT INTO public.scarlett_agents
           (id,status,"activeVersionId","authorId",visibility,"organizationId","projectId","createdAt","updatedAt")
           VALUES ($1,'published',$2,'local','private','local',$3,now(),now())"#,
    )
    .bind(AGENT_ID)
    .bind("route-evidence-agent-v1")
    .bind(V1_PROJECT)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_agent_versions
           (id,"agentId","versionNumber",name,instructions,model,memory,"createdAt")
           VALUES ($1,$2,1,'Route evidence agent','Answer clearly',$3,$4,now())"#,
    )
    .bind("route-evidence-agent-v1")
    .bind(AGENT_ID)
    .bind(json!({"provider":"openai","name":"gpt-4o-mini"}))
    .bind(json!({"type":"inline","config":{"options":{"lastMessages":10,"generateTitle":false}}}))
    .execute(&fx.pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO public.scarlett_threads (id,"resourceId",project_id,title,"createdAt","updatedAt")
           VALUES ($1,'local',$2::uuid,'Mounted response fixture',now(),now())"#,
    )
    .bind(THREAD_ID)
    .bind(super::V1_PROJECT)
    .execute(&fx.pool)
    .await?;
    let user_id = "msg_route_evidence_input";
    let user_content = json!({"format":2,"parts":[{"type":"text","text":"Original prompt."}]});
    let response_content = json!({
        "format":2,
        "parts":[{"type":"text","text":RESPONSE_TEXT}],
        "metadata":{"scarlett":{"response":{
            "agentId":AGENT_ID,
            "model":"openai/gpt-4o-mini",
            "createdAt":1_700_000_000,
            "completedAt":1_700_000_001,
            "status":"completed",
            "usage":{"input_tokens":3,"output_tokens":5,"total_tokens":8,
                "input_tokens_details":{"cached_tokens":0},
                "output_tokens_details":{"reasoning_tokens":0}},
            "tools":[],
            "store":true,
            "messageIds":[RESPONSE_ID],
            "outputItems":[{
                "id":RESPONSE_ID,"type":"message","role":"assistant","status":"completed",
                "content":[{"type":"output_text","text":RESPONSE_TEXT,"annotations":[],"logprobs":[]}]
            }]
        }}}
    });
    for (id, role, content) in [
        (user_id, "user", user_content.to_string()),
        (RESPONSE_ID, "assistant", response_content.to_string()),
    ] {
        sqlx::query(
            r#"INSERT INTO public.scarlett_messages
               (id,thread_id,content,role,type,"createdAt","resourceId")
               VALUES ($1,$2,$3,$4,'text',now(),'local')"#,
        )
        .bind(id)
        .bind(THREAD_ID)
        .bind(content)
        .bind(role)
        .execute(&fx.pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO public.scarlett_responses
           (response_id,conversation_id,agent_id,member_count)
           VALUES ($1,$2,$3,2)"#,
    )
    .bind(RESPONSE_ID)
    .bind(THREAD_ID)
    .bind(AGENT_ID)
    .execute(&fx.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO public.scarlett_response_members
           (message_id,response_id,ordinal,role,content)
           VALUES ($1,$3,1,'user',$4),($2,$3,2,'assistant',$5)"#,
    )
    .bind(user_id)
    .bind(RESPONSE_ID)
    .bind(RESPONSE_ID)
    .bind(user_content.to_string())
    .bind(response_content.to_string())
    .execute(&fx.pool)
    .await?;

    let (status, response) = send(
        &router,
        Method::GET,
        &format!("/api/v1/responses/{RESPONSE_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["id"], RESPONSE_ID);
    assert_eq!(response["object"], "response");
    assert_eq!(response["model"], "openai/gpt-4o-mini");
    assert_eq!(response["status"], "completed");
    assert_eq!(response["store"], true);
    assert_eq!(response["conversation_id"], THREAD_ID);
    assert_eq!(response["previous_response_id"], Value::Null);
    assert_eq!(response["output"][0]["id"], RESPONSE_ID);
    assert_eq!(response["output"][0]["content"][0]["text"], RESPONSE_TEXT);
    assert_eq!(response["usage"]["total_tokens"], 8);

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/v1/responses",
        Some(json!({"agent_id":AGENT_ID,"input":"Hell.","store":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["object"], "response");
    assert_eq!(created["status"], "completed");
    assert_eq!(created["store"], true);
    assert_eq!(created["model"], "openai/gpt-4o-mini");
    assert_eq!(created["output"][0]["content"][0]["text"], CREATED_TEXT);
    let created_id = created["id"].as_str().ok_or("created response has no id")?;
    let created_thread = created["conversation_id"]
        .as_str()
        .ok_or("created response has no conversation")?;
    let persisted: (i64, i64, i64, i64, String) = sqlx::query_as(
        r#"SELECT
            (SELECT count(*) FROM public.scarlett_responses WHERE response_id=$1),
            (SELECT count(*) FROM public.scarlett_response_members WHERE response_id=$1),
            (SELECT count(*) FROM public.scarlett_messages WHERE thread_id=$2),
            (SELECT count(*) FROM public.scarlett_response_members WHERE response_id=$1 AND role='user'),
            (SELECT "resourceId" FROM public.scarlett_threads WHERE id=$2)"#,
    )
    .bind(created_id)
    .bind(created_thread)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(persisted, (1, 2, 2, 1, "local".to_owned()));
    let stored_prompt: String = sqlx::query_scalar(
        "SELECT content::jsonb #>> '{parts,0,text}' FROM public.scarlett_messages WHERE thread_id=$1 AND role='user'",
    )
    .bind(created_thread)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(stored_prompt, "Hell.");
    let (status, fetched) = send(
        &router,
        Method::GET,
        &format!("/api/v1/responses/{created_id}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{fetched}");
    assert_eq!(fetched, created);

    let (status, created) = send(
        &router,
        Method::POST,
        "/api/v1/responses",
        Some(json!({"input":"A root response needs an agent."})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{created}");
    assert_eq!(
        created,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"root","message":"agent_id is required unless previous_response_id is provided"}]
        })
    );
    let (status, invalid_input) = send(
        &router,
        Method::POST,
        "/api/v1/responses",
        Some(json!({"agent_id":AGENT_ID,"input":5})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_input}");
    assert_eq!(
        invalid_input,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"input","message":"Invalid input"}]
        })
    );
    let unchanged: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM public.scarlett_responses), (SELECT count(*) FROM public.scarlett_messages)",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(unchanged, (2, 4));

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        &format!("/api/v1/responses/{RESPONSE_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(
        deleted,
        json!({"id":RESPONSE_ID,"object":"response","deleted":true})
    );
    let remaining: (i64, i64, i64, i64) = sqlx::query_as(
        r#"SELECT
            (SELECT count(*) FROM public.scarlett_responses),
            (SELECT count(*) FROM public.scarlett_response_members),
            (SELECT count(*) FROM public.scarlett_messages WHERE id=$1),
            (SELECT count(*) FROM public.scarlett_messages WHERE id=$2)"#,
    )
    .bind(RESPONSE_ID)
    .bind(user_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(remaining, (1, 2, 0, 1));

    let (status, missing_get) = send(
        &router,
        Method::GET,
        &format!("/api/v1/responses/{RESPONSE_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_get}");
    assert_eq!(
        missing_get,
        json!({"error":{"code":"BRANCH_NOT_FOUND","message":"Thread branch was not found or is not accessible."}})
    );
    let (status, missing_delete) = send(
        &router,
        Method::DELETE,
        &format!("/api/v1/responses/{RESPONSE_ID}"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_delete}");
    assert_eq!(missing_delete, missing_get);
    Ok(())
}
