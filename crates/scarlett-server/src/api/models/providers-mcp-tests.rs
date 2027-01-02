use super::*;
use axum::{Json, extract::{Request, State}, response::IntoResponse};
use std::sync::atomic::{AtomicUsize, Ordering};

const ROOT: &str = "/api/tool-providers/mcp";
const OTHER: &str = "00000000-0000-4000-8000-000000000009";
const TOOLKIT: &str = "tools-fixture~primary";

fn schema() -> Value {
    json!({"type":"object","properties":{"message":{"type":"string"}},"required":["message"]})
}

async fn fake(State(calls): State<Arc<AtomicUsize>>, request: Request) -> Result<axum::response::Response, String> {
    assert_eq!(request.method(), Method::POST);
    assert_eq!(request.uri().path_and_query().ok_or("path_and_query")?.as_str(), "/mcp-fixture");
    assert!(!request.headers().contains_key("authorization"));
    assert!(!request.headers().contains_key("x-api-key"));
    assert_eq!(request.headers()["content-type"], "application/json");
    let body: Value = serde_json::from_slice(&to_bytes(request.into_body(), 8192).await.map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let id = body["id"].clone();
    let result = match body["method"].as_str().ok_or("method")? {
        "initialize" => {
            let version = body["params"]["protocolVersion"].as_str().ok_or("protocolVersion")?;
            let client = &body["params"]["clientInfo"];
            assert!(client["name"].is_string() && client["version"].is_string());
            assert!(id.is_number());
            assert_eq!(body, json!({"jsonrpc":"2.0","id":id,"method":"initialize",
                "params":{"protocolVersion":version,"capabilities":{},"clientInfo":client}}));
            json!({"protocolVersion":version,"capabilities":{"tools":{}},"serverInfo":{"name":"provider-fixture","version":"1"}})
        }
        "notifications/initialized" => {
            assert_eq!(body, json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
            return Ok(StatusCode::ACCEPTED.into_response());
        }
        "tools/list" => {
            assert!(id.is_number());
            let meta = &body["params"]["_meta"];
            assert!(meta["io.modelcontextprotocol/protocolVersion"].is_string());
            assert!(meta["io.modelcontextprotocol/clientInfo"]["name"].is_string());
            assert!(meta["io.modelcontextprotocol/clientCapabilities"].is_object());
            assert!(meta["progressToken"].is_number());
            assert_eq!(body, json!({"jsonrpc":"2.0","id":id,"method":"tools/list","params":{"_meta":meta}}));
            calls.fetch_add(1, Ordering::SeqCst);
            json!({"tools":[{"name":"echo","description":"Remote echo","inputSchema":schema()}]})
        }
        method => panic!("unexpected MCP method {method}"),
    };
    Ok(Json(json!({"jsonrpc":"2.0","id":id,"result":result})).into_response())
}

struct Fixture {
    db: ReplayDb,
    router: Router,
    calls: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Drop for Fixture {
    fn drop(&mut self) { self.task.abort(); }
}

impl Fixture {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let db = start_db().await;
        let pool = storage_at(&db.url()).pool;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/mcp-fixture", listener.local_addr()?);
        sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'local','local','Other',now(),now())")
            .bind(OTHER).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO scarlett_mcp_clients
            (id,status,"activeVersionId","authorId","organizationId","projectId","createdAt","updatedAt")
            VALUES ('tools-fixture','published','tools-version','local','local',$1,now(),now())"#)
            .bind(PROJECT_ID).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO scarlett_mcp_client_versions (id,"mcpClientId","versionNumber",name,servers,"createdAt")
            VALUES ('tools-version','tools-fixture',1,'Fixture',$1,now())"#)
            .bind(json!({"primary":{"type":"http","url":url,"timeout":3000}})).execute(&pool).await?;
        let calls = Arc::new(AtomicUsize::new(0));
        let fake = Router::new().fallback(fake).with_state(calls.clone());
        let task = tokio::spawn(async move { axum::serve(listener, fake).await });
        let router = mounted(&db.url(), ProviderRegistryConfig::default());
        Ok(Self { db, router, calls, task })
    }

    async fn other(&self, method: Method, path: &str, data: Option<Value>) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let before = self.calls.load(Ordering::SeqCst);
        let request = axum::http::Request::builder().extension(crate::connection_metadata::loopback())
            .method(method).uri(path).header("host", "localhost").header("origin", "http://localhost")
            .header("x-scarlett-project", OTHER).header("content-type", "application/json")
            .body(data.map_or_else(Body::empty, |value| Body::from(value.to_string())))?;
        let result = json_response(self.router.clone().oneshot(request).await?).await;
        assert_eq!(self.calls.load(Ordering::SeqCst), before, "foreign request reached MCP: {path}");
        Ok(result)
    }
}

#[tokio::test]
async fn mcp_catalog_probes_scoped_published_servers_and_returns_live_tools() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::start().await?;
    let router = &fixture.router;
    let catalog = "/api/tool-providers";
    let health = format!("{ROOT}/health");
    let kits = format!("{ROOT}/toolkits");
    let tools = format!("{ROOT}/tools?toolkit={TOOLKIT}");
    let detail = format!("{ROOT}/tools/{TOOLKIT}~echo/schema");
    assert_eq!(get(router, catalog).await.1["providers"][0]["id"], "mcp");
    assert_eq!(get(router, &health).await, (StatusCode::OK, json!({"ok":true})));
    assert_eq!(get(router, &kits).await.1["data"], json!([{"slug":TOOLKIT,"name":"primary"}]));
    assert_eq!(get(router, &tools).await.1["data"], json!([{"slug":format!("{TOOLKIT}~echo"),"name":"echo","description":"Remote echo","toolkit":TOOLKIT}]));
    assert_eq!(get(router, &detail).await, (StatusCode::OK, schema()));
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 5);
    assert_eq!(fixture.other(Method::GET, catalog, None).await?.1["providers"], json!([]));
    assert_eq!(fixture.other(Method::GET, &health, None).await?.1["ok"], false);
    assert_eq!(fixture.other(Method::GET, &kits, None).await?.1["data"], json!([]));
    assert_eq!(fixture.other(Method::GET, &tools, None).await?.1["data"], json!([]));
    assert_eq!(fixture.other(Method::GET, &detail, None).await?.0, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn mcp_connections_use_live_health_and_reject_cross_project_access() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::start().await?;
    let router = &fixture.router;
    let fields = format!("{ROOT}/connection-fields?toolkit={TOOLKIT}");
    let authorize = format!("{ROOT}/authorize");
    let list = format!("{ROOT}/connections?toolkit={TOOLKIT}");
    let batch = format!("{ROOT}/connection-status");
    let authorization = json!({"toolkit":TOOLKIT,"label":"Work"});
    assert_eq!(get(router, &fields).await, (StatusCode::OK, json!({"fields":[]})));
    let (status, linked) = send_json(router, Method::POST, &authorize, authorization.clone()).await;
    assert_eq!(status, StatusCode::OK, "{linked}");
    let id = linked["authId"].as_str().ok_or("authId")?;
    let poll = format!("{ROOT}/auth-status/{id}");
    let delete_path = format!("{ROOT}/connections/{id}?toolkit={TOOLKIT}");
    let statuses = json!({"items":[{"connectionId":id,"toolkit":TOOLKIT}]});
    assert_eq!(linked["url"], "/api/mcp/tools-fixture/tools?server=primary");
    assert_eq!(fixture.other(Method::POST, &authorize, Some(authorization)).await?.0, StatusCode::NOT_FOUND);
    for path in [&fields, &poll, &list] {
        assert_eq!(fixture.other(Method::GET, path, None).await?.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(fixture.other(Method::POST, &batch, Some(statuses.clone())).await?.1["items"][id]["connected"], false);
    assert_eq!(fixture.other(Method::DELETE, &delete_path, None).await?.0, StatusCode::FORBIDDEN);
    assert_eq!(get(router, &poll).await.1["status"], "completed");
    assert_eq!(get(router, &list).await.1["items"], json!([{"connectionId":id,"label":"Work","status":"active","scope":"per-author","authorId":"local"}]));
    assert_eq!(send_json(router, Method::POST, &batch, statuses).await.1["items"][id]["connected"], true);
    assert_eq!(fixture.calls.load(Ordering::SeqCst), 5);
    assert_eq!(json_response(delete(router, &delete_path).await).await,
        (StatusCode::OK, json!({"ok":true,"revoked":false})));
    let pool = storage_at(&fixture.db.url()).pool;
    let remaining: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM scarlett_tool_provider_connections WHERE "connectionId"=$1"#)
        .bind(id).fetch_one(&pool).await?;
    assert_eq!(remaining, 0);
    Ok(())
}
