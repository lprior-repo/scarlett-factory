use super::*;
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};

const OTHER: &str = "6bc3a8d2-856b-41ca-a3fb-bd04449c503a";
const AGENT: &str = "catalog-agent";
const CLIENT: &str = "catalog-client";
const CUSTOM: &str = "publish-card";
const EXECUTE: &str = "/api/agents/catalog-agent/tools/publish-card/execute";
const APPROVE: &str = "/api/agents/catalog-agent/approve-tool-call";

fn schema() -> Value {
    json!({"type":"object","properties":{"title":{"type":"string","minLength":3}},"required":["title"],"additionalProperties":false})
}

fn alias_schema() -> Value {
    json!({"type":"object","$defs":{"title":{"type":"string"}},"properties":{"title":{"$ref":"#/$defs/title"}},
        "required":["title"],"additionalProperties":false})
}

#[derive(Default)]
struct Counts {
    discovery: AtomicUsize,
    effects: AtomicUsize,
}

struct Provider {
    endpoint: String,
    counts: Arc<Counts>,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Drop for Provider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn fake(counts: axum::extract::State<Arc<Counts>>, request: Request<Body>) -> Result<axum::response::Response, String> {
    use axum::response::IntoResponse;
    assert_eq!(request.method(), Method::POST);
    assert_eq!(request.uri().path_and_query().map(|path| path.as_str()), Some("/catalog-rpc"));
    assert!(request.headers().get(header::AUTHORIZATION).is_none());
    let approved = request.headers().get("idempotency-key").cloned();
    let body: Value = serde_json::from_slice(&to_bytes(request.into_body(), 8192).await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let method = body["method"].as_str().ok_or("RPC method")?;
    let id = body["id"].clone();
    let result = match method {
        "initialize" => {
            let version = body["params"]["protocolVersion"].as_str().ok_or("protocol version")?;
            let client = &body["params"]["clientInfo"];
            assert!(client["name"].is_string() && client["version"].is_string());
            assert!(id.is_number());
            assert_eq!(body, json!({"jsonrpc":"2.0","id":id,"method":"initialize",
                "params":{"protocolVersion":version,"capabilities":{},"clientInfo":client}}));
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"catalog-fixture","version":"1"}})
        }
        "notifications/initialized" => {
            assert_eq!(body, json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
            return Ok(StatusCode::ACCEPTED.into_response());
        }
        "tools/list" => {
            assert!(approved.is_none());
            assert!(id.is_number());
            let meta = &body["params"]["_meta"];
            assert!(meta["io.modelcontextprotocol/protocolVersion"].is_string());
            assert!(meta["io.modelcontextprotocol/clientInfo"]["name"].is_string());
            assert!(meta["io.modelcontextprotocol/clientCapabilities"].is_object());
            assert!(meta["progressToken"].is_number());
            assert_eq!(body, json!({"jsonrpc":"2.0","id":id,"method":"tools/list","params":{"_meta":meta}}));
            counts.discovery.fetch_add(1, Ordering::SeqCst);
            json!({"tools":[{"name":"publish","description":"Publish a title","inputSchema":schema()}]})
        }
        "tools/call" => {
            let idempotency = approved.as_ref().ok_or("missing approval id")?
                .to_str().map_err(|error| error.to_string())?;
            assert!(uuid::Uuid::parse_str(idempotency).is_ok());
            assert!(id.is_number());
            assert_eq!(body, json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":"publish","arguments":{"title":"First release"},"_meta":body["params"]["_meta"]}}));
            let sequence = counts.effects.fetch_add(1, Ordering::SeqCst) + 1;
            json!({"content":[{"type":"text","text":format!("receipt:{sequence}")}]})
        }
        _ => panic!("unexpected MCP request: {method}"),
    };
    Ok(axum::Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response())
}

async fn provider() -> TestResult<Provider> {
    let socket = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
    let endpoint = format!("http://{}/catalog-rpc", socket.local_addr()?);
    let counts = Arc::new(Counts::default());
    let app = Router::new().fallback(fake).with_state(Arc::clone(&counts));
    let server = tokio::spawn(async move { axum::serve(socket, app).await });
    Ok(Provider { endpoint, counts, server })
}

async fn mcp_connection(fx: &Fixture, endpoint: &str) -> TestResult {
    sqlx::query(r#"INSERT INTO scarlett_mcp_clients
        (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt")
        VALUES ($1,'published','catalog-version','local','local',$2,now(),now())"#)
        .bind(CLIENT).bind(V1_PROJECT).execute(&fx.pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_mcp_client_versions
        (id,"mcpClientId","versionNumber",name,servers,"createdAt")
        VALUES ('catalog-version',$1,1,'Catalog client',$2,now())"#)
        .bind(CLIENT).bind(json!({"primary":{"type":"http","url":endpoint,"timeout":3000}}))
        .execute(&fx.pool).await?;
    Ok(())
}

async fn agent(router: &Router, id: &str, tools: Value) -> TestResult {
    let (status, result) = send(router, Method::POST, "/api/stored/agents", Some(json!({
        "id":id,"name":id,"instructions":"Use assigned tools only",
        "model":{"provider":"openai","name":"gpt-4o-mini"},"tools":tools
    }))).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    Ok(())
}

async fn setup() -> TestResult<(Fixture, Router, Provider)> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let provider = provider().await?;
    mcp_connection(&fx, &provider.endpoint).await?;
    agent(&router, AGENT, json!({CUSTOM:{"id":CUSTOM,"description":"Publish an approved release card",
        "inputSchema":alias_schema(),"implementation":{"type":"mcp","clientId":CLIENT,"server":"primary","tool":"publish"}}})).await?;
    seed_mcp_project(&fx, "local", OTHER).await?;
    Ok((fx, router, provider))
}

async fn in_other_project(router: &Router, method: Method, path: &str, body: Option<Value>) -> TestResult<(StatusCode, Value)> {
    let (status, _, data) = raw_project(router, method, path, Some(OTHER), body).await?;
    Ok((status, serde_json::from_slice(&data)?))
}

#[tokio::test]
async fn lists_native_stored_and_mcp_tools_only_in_the_owning_project() -> TestResult {
    let (_fx, router, fake) = setup().await?;
    let (status, tools) = send(&router, Method::GET, "/api/tools", None).await?;
    assert_eq!(status, StatusCode::OK, "{tools}");
    assert_eq!(tools["chunk-document"]["id"], "chunk-document");
    assert!(tools.get("request_access").is_none());
    assert_eq!(tools[CUSTOM]["description"], "Publish an approved release card");
    assert_eq!(tools[CUSTOM]["requireApproval"], true);
    let mcp = tools.as_object().ok_or("catalog is not a map")?.values()
        .find(|tool| tool["source"] == "mcp").ok_or("missing live MCP tool")?;
    assert_eq!(mcp["name"], "publish");
    assert_eq!(mcp["inputSchema"], schema());
    let remote = mcp["id"].as_str().ok_or("missing MCP id")?;
    let (status, foreign) = in_other_project(&router, Method::GET, "/api/tools", None).await?;
    assert_eq!(status, StatusCode::OK, "{foreign}");
    assert!(foreign.get(CUSTOM).is_none() && foreign.get(remote).is_none());
    assert_eq!(foreign["chunk-document"], tools["chunk-document"]);
    assert_eq!(fake.counts.discovery.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn tool_detail_uses_the_live_catalog_and_hides_foreign_tools() -> TestResult {
    let (_fx, router, fake) = setup().await?;
    let custom_path = format!("/api/tools/{CUSTOM}");
    let (status, custom) = send(&router, Method::GET, &custom_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{custom}");
    assert_eq!(custom["source"], "stored");
    assert_eq!(custom["inputSchema"], alias_schema());
    let (_, tools) = send(&router, Method::GET, "/api/tools", None).await?;
    let (id, expected) = tools.as_object().ok_or("catalog is not a map")?.iter()
        .find(|(_, tool)| tool["source"] == "mcp").ok_or("missing MCP tool")?;
    let remote_path = format!("/api/tools/{id}");
    let (status, remote) = send(&router, Method::GET, &remote_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{remote}");
    assert_eq!(&remote, expected);
    for path in [&custom_path, &remote_path] {
        assert_eq!(in_other_project(&router, Method::GET, path, None).await?.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(fake.counts.discovery.load(Ordering::SeqCst), 3);
    Ok(())
}

#[tokio::test]
async fn agent_execution_validates_approval_and_replays_once_across_routers() -> TestResult {
    let (fx, router, fake) = setup().await?;
    agent(&router, "catalog-unassigned", json!({})).await?;
    let payload = json!({"toolCallId":"release-001","data":{"title":"First release"},
        "requestContext":{"threadId":"thread-1","resourceId":"resource-1"}});
    let (status, _) = send(&router, Method::POST, "/api/agents/catalog-unassigned/tools/publish-card/execute", Some(payload.clone())).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = in_other_project(&router, Method::POST, EXECUTE, Some(payload.clone())).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    for title in [json!(42), json!("ab")] {
        let (status, invalid) = send(&router, Method::POST, EXECUTE,
            Some(json!({"toolCallId":"release-001","data":{"title":title}}))).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    }
    let (status, pending) = send(&router, Method::POST, EXECUTE, Some(payload.clone())).await?;
    assert_eq!(status, StatusCode::ACCEPTED, "{pending}");
    assert_eq!(pending["status"], "requires-approval");
    assert_eq!(fake.counts.effects.load(Ordering::SeqCst), 0);
    let decision = json!({"runId":pending["runId"],"toolCallId":"release-001"});
    assert_eq!(in_other_project(&router, Method::POST, APPROVE, Some(decision.clone())).await?.0, StatusCode::NOT_FOUND);
    let (status, accepted) = send(&router, Method::POST, APPROVE, Some(decision)).await?;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    assert_eq!(accepted["accepted"], true);
    let restarted = router_for(&fx).await?;
    let (first, second) = tokio::join!(
        send(&router, Method::POST, EXECUTE, Some(payload.clone())),
        send(&restarted, Method::POST, EXECUTE, Some(payload)),
    );
    let (first, second) = (first?, second?);
    let result = if first.0 == StatusCode::OK { &first } else { &second };
    assert_eq!(result.0, StatusCode::OK, "{first:?}, {second:?}");
    assert_eq!(result.1.pointer("/result/content/0/text"), Some(&json!("receipt:1")));
    let replay = json!({"requestContext":{"resourceId":"resource-1","threadId":"thread-1"},
        "data":{"title":"First release"},"toolCallId":"release-001"});
    assert_eq!(&send(&restarted, Method::POST, EXECUTE, Some(replay)).await?, result);
    let (status, _) = send(&restarted, Method::POST, EXECUTE, Some(json!({"toolCallId":"release-001","data":{"title":"Changed"}}))).await?;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(fake.counts.effects.load(Ordering::SeqCst), 1);
    Ok(())
}
