use super::*;
use axum::{Json, extract::{Request, State}, response::IntoResponse};
use std::collections::VecDeque;
use std::sync::Mutex;

const FOREIGN: &str = "00000000-0000-4000-8000-000000000002";
const ROOT: &str = "/api/tool-providers/composio";
const TOOLKIT: &str = "live";

struct Call {
    method: Method,
    path: &'static str,
    body: Option<Value>,
    response: (StatusCode, Value),
}

type Script = Arc<Mutex<VecDeque<Call>>>;

async fn provider(State(script): State<Script>, request: Request) -> Result<axum::response::Response, String> {
    let (parts, body) = request.into_parts();
    let expected = {
        let mut script = script.lock().map_err(|error| error.to_string())?;
        assert!(!script.is_empty(), "unexpected provider request: {} {}", parts.method, parts.uri);
        script.pop_front().ok_or("provider request script is empty")?
    };
    assert_eq!(parts.method, expected.method);
    assert_eq!(parts.uri.path_and_query().ok_or("path_and_query")?.as_str(), expected.path);
    assert!(parts.headers.get("x-api-key").is_some_and(|key| key == "test-project"));
    assert!(!parts.headers.contains_key("authorization"));
    let bytes = to_bytes(body, 8192).await.map_err(|e| e.to_string())?;
    if let Some(expected) = expected.body {
        assert_eq!(parts.headers["content-type"], "application/json");
        assert_eq!(serde_json::from_slice::<Value>(&bytes).map_err(|e| e.to_string())?, expected);
    } else {
        assert!(bytes.is_empty());
    }
    if expected.response.0 == StatusCode::NO_CONTENT {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    Ok((expected.response.0, Json(expected.response.1)).into_response())
}

struct Fixture {
    db: ReplayDb,
    address: std::net::SocketAddr,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
    script: Script,
    router: Router,
}

impl Drop for Fixture {
    fn drop(&mut self) { self.task.abort(); }
}

impl Fixture {
    async fn start(calls: impl IntoIterator<Item = Call>) -> Result<Self, Box<dyn std::error::Error>> {
        let db = start_db().await;
        let pool = storage_at(&db.url()).pool;
        sqlx::query("INSERT INTO projects (id,org_id,created_by,name,created_at,updated_at) VALUES ($1::uuid,'foreign','other','Other',now(),now())")
            .bind(FOREIGN).execute(&pool).await?;
        let script = Arc::new(Mutex::new(calls.into_iter().collect()));
        let fake = Router::new().fallback(provider).with_state(script.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let config = ProviderRegistryConfig::default().with_composio(address);
        let task = tokio::spawn(async move { axum::serve(listener, fake).await });
        let router = mounted(&db.url(), config);
        Ok(Self { db, address, task, script, router })
    }

    async fn denied(&self, method: Method, path: &str, body: Option<Value>) -> Result<(), Box<dyn std::error::Error>> {
        let before = self.script.lock().map_err(|e| e.to_string())?.len();
        let body = body.as_ref().map(serde_json::to_vec).transpose()?;
        let request = axum::http::Request::builder()
            .extension(crate::connection_metadata::loopback()).method(method).uri(path)
            .header("host", "localhost").header("origin", "http://localhost")
            .header("x-scarlett-project", FOREIGN).header("content-type", "application/json")
            .body(body.map_or_else(Body::empty, Body::from))?;
        let response = self.router.clone().oneshot(request).await?;
        assert!(matches!(response.status(), StatusCode::FORBIDDEN | StatusCode::NOT_FOUND), "{path}: {}", response.status());
        assert_eq!(self.script.lock().map_err(|e| e.to_string())?.len(), before);
        Ok(())
    }

    fn complete(&self) -> Result<(), Box<dyn std::error::Error>> { assert!(self.script.lock().map_err(|e| e.to_string())?.is_empty()); Ok(()) }
}

fn provider_failure(error: super::super::adapter::Failure) -> String {
    use super::super::adapter::Failure;
    match error {
        Failure::Upstream => "provider upstream response failed".into(),
        Failure::Storage => "provider storage failed".into(),
        Failure::Missing => "provider resource missing".into(),
        Failure::Invalid(reason) => format!("invalid provider request: {reason}"),
        Failure::Unavailable => "provider adapter unavailable".into(),
        Failure::Conflict => "provider connection conflict".into(),
    }
}

fn get_call(path: &'static str, result: Value) -> Call {
    Call { method: Method::GET, path, body: None, response: (StatusCode::OK, result) }
}

#[tokio::test]
async fn live_catalog_uses_provider_data_and_denies_foreign_projects() -> Result<(), Box<dyn std::error::Error>> {
    let kit = json!({"items":[{"slug":"live","name":"Live catalog","meta":{"logo":"https://example.test/live.svg"}}]});
    let schema = json!({"type":"object","properties":{"message":{"type":"string"}}});
    let fixture = Fixture::start([
        get_call("/api/v3.1/toolkits?limit=1", kit.clone()),
        get_call("/api/v3.1/toolkits?limit=1", kit.clone()),
        Call { method: Method::GET, path: "/api/v3.1/toolkits?limit=1", body: None, response: (StatusCode::BAD_GATEWAY, json!(null)) },
        get_call("/api/v3.1/toolkits?limit=200", kit),
        get_call("/api/v3.1/tools?limit=200&toolkit_slug=live", json!({"items":[{"slug":"LIVE_ECHO","name":"Live echo","toolkit":{"slug":"live"},"description":"Current provider data"}]})),
        get_call("/api/v3.1/tools/LIVE_ECHO", json!({"slug":"LIVE_ECHO","input_parameters":schema})),
    ]).await?;
    let paths = ["/api/tool-providers", "/api/tool-providers/composio/health", "/api/tool-providers/composio/toolkits",
        "/api/tool-providers/composio/tools?toolkit=live&search=echo", "/api/tool-providers/composio/tools/LIVE_ECHO/schema"];
    for path in paths { fixture.denied(Method::GET, path, None).await?; }
    let router = &fixture.router;
    let (status, providers) = get(router, paths[0]).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(providers["providers"][0]["id"], "composio");
    assert_eq!(providers["providers"][0]["capabilities"]["supportsRevoke"], true);
    assert_eq!(get(router, paths[1]).await, (StatusCode::OK, json!({"ok":true})));
    assert_eq!(get(router, paths[1]).await.1["ok"], false);
    assert_eq!(get(router, paths[2]).await, (StatusCode::OK, json!({"data":[{"slug":"live","name":"Live catalog","icon":"https://example.test/live.svg"}],"pagination":{"hasMore":false}})));
    assert_eq!(get(router, paths[3]).await.1["data"], json!([{"slug":"LIVE_ECHO","name":"Live echo","description":"Current provider data","toolkit":"live"}]));
    assert_eq!(get(router, paths[4]).await, (StatusCode::OK, schema));
    fixture.complete()?;
    Ok(())
}

fn account_calls() -> [Call; 5] {
    let config = json!({"items":[{"id":"cfg_live","status":"ENABLED","toolkit":{"slug":"live"},"expected_input_fields":[{"name":"site","displayName":"Site","description":"Live site","type":"string","required":true,"user_visible":true}]}]});
    let account = json!({"id":"ca_live","toolkit":{"slug":"live"},"status":"ACTIVE","is_disabled":false});
    let config_path = "/api/v3.1/auth_configs?toolkit_slug=live&show_disabled=false&limit=200";
    [
        get_call(config_path, config.clone()), get_call(config_path, config),
        Call { method: Method::POST, path: "/api/v3.1/connected_accounts/link", body: Some(json!({"auth_config_id":"cfg_live","user_id":"local","connection_data":{"site":"example"}})), response: (StatusCode::CREATED, json!({"connected_account_id":"ca_live","redirect_url":"https://example.test/connect"})) },
        get_call("/api/v3.1/connected_accounts/ca_live", account.clone()),
        get_call("/api/v3.1/connected_accounts?connected_account_ids=ca_live&account_type=ALL&limit=50", json!({"items":[account]})),
    ]
}

#[tokio::test]
async fn live_connection_authorization_and_status_use_scoped_storage() -> Result<(), Box<dyn std::error::Error>> {
    let mut calls = VecDeque::from(account_calls());
    calls.push_back(get_call("/api/v3.1/connected_accounts?connected_account_ids=ca_live&account_type=ALL&limit=50", json!({"items":[{"id":"ca_live","toolkit":{"slug":"live"},"status":"EXPIRED","is_disabled":false}]})));
    let fixture = Fixture::start(calls).await?;
    let router = &fixture.router;
    let auth = json!({"toolkit":TOOLKIT,"label":"Work","config":{"site":"example"}});
    let statuses = json!({"items":[{"toolkit":TOOLKIT,"connectionId":"ca_live"}]});
    let fields = format!("{ROOT}/connection-fields?toolkit=live");
    let authorize = format!("{ROOT}/authorize");
    let poll = format!("{ROOT}/auth-status/ca_live");
    let list = format!("{ROOT}/connections?toolkit=live");
    let batch = format!("{ROOT}/connection-status");
    fixture.denied(Method::GET, &fields, None).await?;
    fixture.denied(Method::POST, &authorize, Some(auth.clone())).await?;
    assert_eq!(get(router, &fields).await, (StatusCode::OK, json!({"fields":[{"name":"site","displayName":"Site","description":"Live site","type":"string","required":true}]})));
    assert_eq!(send_json(router, Method::POST, &authorize, auth).await, (StatusCode::OK, json!({"authId":"ca_live","url":"https://example.test/connect"})));
    fixture.denied(Method::GET, &poll, None).await?;
    fixture.denied(Method::GET, &list, None).await?;
    fixture.denied(Method::POST, &batch, Some(statuses.clone())).await?;
    assert_eq!(get(router, &poll).await, (StatusCode::OK, json!({"status":"completed"})));
    assert_eq!(get(router, &list).await.1["items"], json!([{"connectionId":"ca_live","status":"active","label":"Work","scope":"per-author","authorId":"local"}]));
    assert_eq!(send_json(router, Method::POST, &batch, statuses).await, (StatusCode::OK, json!({"items":{"ca_live":{"connected":false}}})));
    fixture.complete()?;
    Ok(())
}

#[tokio::test]
async fn failed_revocation_keeps_the_row_and_retries_the_mapped_remote_id() -> Result<(), Box<dyn std::error::Error>> {
    let call = |status| Call { method: Method::DELETE, path: "/api/v3.1/connected_accounts/ca_live", body: None, response: (status, json!(null)) };
    let fixture = Fixture::start([call(StatusCode::BAD_GATEWAY), call(StatusCode::NO_CONTENT)]).await?;
    let pool = storage_at(&fixture.db.url()).pool;
    sqlx::query(r#"INSERT INTO scarlett_tool_provider_connections
        ("authorId","providerId","connectionId",toolkit,scope,org_id,project_id,"createdAt","updatedAt")
        VALUES ('local','composio','pin_live','live','per-author','local',$1::uuid,now(),now())"#)
        .bind(PROJECT_ID).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO scarlett_provider_accounts ("authorId","providerId","connectionId",account_id)
        VALUES ('local','composio','pin_live','ca_live')"#).execute(&pool).await?;
    let path = format!("{ROOT}/connections/pin_live?toolkit=live");
    fixture.denied(Method::DELETE, &path, None).await?;
    assert_eq!(delete(&fixture.router, &path).await.status(), StatusCode::BAD_GATEWAY);
    let revoking: bool = sqlx::query_scalar(r#"SELECT revoking FROM scarlett_tool_provider_connections WHERE "connectionId"='pin_live'"#)
        .fetch_one(&pool).await?;
    assert!(revoking);
    sqlx::query(r#"UPDATE scarlett_tool_provider_connections SET revoke_after = now() WHERE "connectionId" = 'pin_live'"#)
        .execute(&pool).await?;
    let config = ProviderRegistryConfig::default().with_composio(fixture.address);
    let adapter = super::super::adapter::resolve(&config, "composio").map_err(provider_failure)?;
    assert!(super::super::revoke::retry_due(&pool, adapter).await.map_err(provider_failure)?);
    let remaining_connections: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM scarlett_tool_provider_connections WHERE "connectionId"='pin_live'"#)
        .fetch_one(&pool).await?;
    assert_eq!(remaining_connections, 0);
    let remaining: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM scarlett_provider_accounts WHERE "connectionId"='pin_live'"#)
        .fetch_one(&pool).await?;
    assert_eq!(remaining, 0);
    fixture.complete()?;
    Ok(())
}
