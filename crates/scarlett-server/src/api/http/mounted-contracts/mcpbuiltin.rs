use super::*;
use crate::units::builtin_mcp::{HostOptions, Settings, mount};

#[path = "mcpparity.rs"]
mod contract;
#[path = "mcpparityevents.rs"]
mod parity_events;
#[path = "mcpparitytasks.rs"]
mod parity_tasks;
#[path = "mcpregistry.rs"]
mod registry;
#[path = "mcplegacysse.rs"]
mod legacy_sse;

const TOKEN: &str = "example-local-test-token-1234567890";
const META: &str = "/.well-known/oauth-protected-resource";
const ORIGIN: &str = "http://localhost:4111";
const PROJECT: &str = "a7100000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "a7100000-0000-4000-8000-000000000002";
const MODERN: &str = "2026-07-28";

async fn seed_project(fx: &Fixture, org_id: &str, project: &str) -> TestResult {
    seed_mcp_project(fx, org_id, project).await
}

async fn in_project(fx: &Fixture, router: Router, project: &str) -> TestResult<Router> {
    in_project_as(fx, router, project, project).await
}

async fn in_project_as(
    fx: &Fixture,
    router: Router,
    identity: &str,
    project: &str,
) -> TestResult<Router> {
    seed_project(fx, "local", project).await?;
    seed_mcp_identity_credential(fx, identity, project, None).await?;
    let header = axum::http::HeaderValue::from_str(project)?;
    let router = router.layer(axum::middleware::map_request(
        move |mut request: Request<Body>| {
            let header = header.clone();
            async move {
                request.headers_mut().insert("x-scarlett-project", header);
                request
            }
        },
    ));
    with_mcp_credential(router, identity)
}
pub(super) async fn base_with_pool(fx: &Fixture) -> TestResult<(Router, sqlx::PgPool)> {
    let storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    let pool = storage.pool.clone();
    let router = crate::units::test_app(storage).layer(axum::Extension(
        crate::units::observability_store::LocalObservabilityForTest,
    ));
    Ok((router, pool))
}

fn hosted(router: Router, host: HostOptions) -> Router {
    mount(
        router,
        Settings::new(None, ORIGIN, None, false, false).map(|settings| settings.hosted_with(host)),
    )
}

fn modern_request(
    path: &str,
    method: &str,
    named: Option<&str>,
    capabilities: Value,
    mut params: Value,
) -> TestResult<Request<Body>> {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion":MODERN,
        "io.modelcontextprotocol/clientCapabilities":capabilities
    });
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header("mcp-protocol-version", MODERN)
        .header("mcp-method", method);
    if let Some(named) = named {
        request = request.header("mcp-name", named);
    }
    let message = json!({"jsonrpc":"2.0","id":7,"method":method,"params":params});
    Ok(request.body(Body::from(message.to_string()))?)
}

async fn modern(
    router: &Router,
    method: &str,
    named: Option<&str>,
    capabilities: Value,
    params: Value,
) -> TestResult<(StatusCode, Value)> {
    let request = modern_request("/api/mcp/scarlett/mcp", method, named, capabilities, params)?;
    let response = timeout(Duration::from_secs(30), router.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024).await?;
    Ok((status, serde_json::from_slice(&bytes)?))
}

#[tokio::test]
async fn project_scoped_rest_requires_a_known_project_owned_by_the_caller() -> TestResult {
    const FOREIGN_PROJECT: &str = "a7100000-0000-4000-8000-000000000003";
    const UNKNOWN_PROJECT: &str = "a7100000-0000-4000-8000-000000000004";
    let fx = fixture().await?;
    seed_project(&fx, "local", PROJECT).await?;
    seed_project(&fx, "foreign", FOREIGN_PROJECT).await?;
    let router = hosted(router_for(&fx).await?, HostOptions::default());
    let router = with_mcp_credential(router, PROJECT)?;
    seed_mcp_credential(&fx, PROJECT, None).await?;
    for (method, path, body) in [
        (Method::GET, "/api/mcp/v0/servers", None),
        (Method::GET, "/api/mcp/v0/servers/scarlett", None),
        (Method::GET, "/api/mcp/scarlett/events", None),
        (Method::GET, "/api/mcp/scarlett/tasks", None),
        (
            Method::POST,
            "/api/mcp/scarlett/tasks/find",
            Some(json!({"taskId":"missing"})),
        ),
    ] {
        for (project, expected, code) in [
            (None, StatusCode::BAD_REQUEST, Some("project_required")),
            (
                Some(UNKNOWN_PROJECT),
                StatusCode::NOT_FOUND,
                Some("project_not_found"),
            ),
            (
                Some(FOREIGN_PROJECT),
                StatusCode::NOT_FOUND,
                Some("project_not_found"),
            ),
            (
                Some(PROJECT),
                if method == Method::POST {
                    StatusCode::NOT_FOUND
                } else {
                    StatusCode::OK
                },
                None,
            ),
        ] {
            let mut request = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(method.clone())
                .uri(path)
                .header(header::HOST, "localhost")
                .header(header::ORIGIN, "http://localhost");
            if let Some(project) = project {
                request = request.header("x-scarlett-project", project);
            }
            let bytes = if let Some(body) = &body {
                request = request.header(header::CONTENT_TYPE, "application/json");
                Body::from(body.to_string())
            } else {
                Body::empty()
            };
            let response = router.clone().oneshot(request.body(bytes)?).await?;
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 1024 * 1024).await?;
            let value: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(status, expected, "{method} {path}: {value}");
            if let Some(code) = code {
                assert_eq!(value["code"], code, "{method} {path}: {value}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn tool_execution_rejects_unverified_projects() -> TestResult {
    let fx = fixture().await?;
    seed_project(&fx, "local", PROJECT).await?;
    seed_project(&fx, "foreign", OTHER_PROJECT).await?;
    seed_mcp_credential(&fx, PROJECT, None).await?;
    let router = with_mcp_credential(hosted(router_for(&fx).await?, HostOptions::default()), PROJECT)?;
    let path = "/api/mcp/scarlett/tools/list_agents/execute";
    for (project, expected) in [(None, StatusCode::BAD_REQUEST), (Some(OTHER_PROJECT), StatusCode::NOT_FOUND), (Some(PROJECT), StatusCode::OK)] {
        let (status, _, bytes) = raw_project(&router, Method::POST, path, Some(json!({"data":{}})), project).await?;
        assert_eq!(status, expected, "{}", String::from_utf8_lossy(&bytes));
        if expected == StatusCode::OK {
            let body: Value = serde_json::from_slice(&bytes)?;
            assert!(body["result"]["agents"].is_array());
        }
    }
    Ok(())
}

fn tool(name: &str, args: Value) -> Value {
    json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":name,"arguments":args}})
}

async fn rpc(router: &Router, path: &str, message: Value) -> TestResult<Value> {
    let (status, result) = send(router, Method::POST, path, Some(message)).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    Ok(result)
}

#[tokio::test]
async fn discovery_challenges_only_when_protected_and_never_accepts_another_origin() -> TestResult {
    let fx = fixture().await?;
    let base = router_for(&fx).await?;
    let settings = Settings::new(
        Some(TOKEN),
        ORIGIN,
        Some("https://auth.example.test/tenant"),
        false,
        false,
    );
    let router = mount(base.clone(), settings);
    let (status, _, _) = raw(&router, Method::GET, "/api/mcp/builtin", None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    seed_mcp_credential(&fx, PROJECT, None).await?;
    let authenticated = with_mcp_credential(router.clone(), PROJECT)?;
    let descriptor = send(&authenticated, Method::GET, "/api/mcp/builtin", None)
        .await?
        .1;
    assert_eq!(descriptor["auth"]["type"], "protected");
    assert!(!descriptor.to_string().contains(TOKEN));
    let suffix = format!("{META}/api/mcp");
    for path in [META, &suffix] {
        assert_eq!(
            send(&base, Method::GET, path, None).await?.0,
            StatusCode::NOT_FOUND
        );
        let (status, headers, bytes) = raw(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            json!({"resource":"http://localhost:4111/api/mcp","authorization_servers":["https://auth.example.test/tenant"],"bearer_methods_supported":["header"]})
        );
    }
    for (token, origin, expected) in [
        (None, ORIGIN, 401),
        (Some("wrong"), ORIGIN, 401),
        (Some(TOKEN), "https://foreign.example", 401),
        (Some(TOKEN), ORIGIN, 200),
    ] {
        let mut request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri("/api/mcp")
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some(secret) = token {
            request = request.header(header::AUTHORIZATION, format!("Bearer {secret}"));
        }
        let response = router
            .clone()
            .oneshot(request.body(Body::from(
                json!({"jsonrpc":"2.0","id":"ping-1","method":"ping"}).to_string(),
            ))?)
            .await?;
        assert_eq!(response.status().as_u16(), expected);
        if expected == 401 && origin == ORIGIN {
            assert_eq!(
                response.headers()[header::WWW_AUTHENTICATE],
                format!("Bearer resource_metadata=\"{ORIGIN}{suffix}\"")
            );
        }
        if expected == 200 {
            assert_eq!(
                serde_json::from_slice::<Value>(&to_bytes(response.into_body(), 4096).await?)?,
                json!({"jsonrpc":"2.0","id":"ping-1","result":{}})
            );
        }
    }
    assert!(Settings::new(Some("short"), ORIGIN, None, false, false).is_none());
    assert!(
        Settings::new(
            Some(TOKEN),
            ORIGIN,
            Some("http://invalid.example"),
            false,
            false
        )
        .is_none()
    );
    assert!(Settings::new(None, ORIGIN, Some("https://auth.example"), false, false).is_none());
    Ok(())
}

#[tokio::test]
async fn unconfigured_mcp_unauthorized_responses_still_carry_a_challenge() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    for (method, path) in [
        (Method::POST, "/api/mcp"),
        (Method::GET, "/api/mcp/builtin"),
        (Method::GET, "/api/mcp/tasks"),
    ] {
        let request = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(method)
            .uri(path)
            .header(header::HOST, "localhost")
            .header(header::ORIGIN, "http://localhost")
            .header(header::AUTHORIZATION, "Bearer invalid")
            .body(Body::empty())?;
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(response.headers()[header::WWW_AUTHENTICATE], "Bearer");
    }
    Ok(())
}

#[tokio::test]
async fn negotiated_catalogue_narrows_both_listing_and_execution() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(
        &fx,
        mount(
            router_for(&fx).await?,
            Settings::new(None, ORIGIN, None, true, false),
        ),
        PROJECT,
    )
    .await?;
    assert_eq!(
        send(&router, Method::GET, META, None).await?.0,
        StatusCode::NOT_FOUND
    );
    let (status, headers, _) = raw(&router, Method::GET, "/api/mcp", None).await?;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers[header::ALLOW], "POST, OPTIONS");
    let path = "/api/mcp?toolsets=agents&readonly=0";
    let init=rpc(&router,path,json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{"clientInfo":{"name":"native","version":"1"},"capabilities":{},"protocolVersion":"2025-06-18"}})).await?;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(
        send(
            &router,
            Method::POST,
            path,
            Some(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        )
        .await?
        .0,
        StatusCode::ACCEPTED
    );
    let list = rpc(
        &router,
        path,
        json!({"jsonrpc":"2.0","method":"tools/list","id":2}),
    )
    .await?;
    let names = list["result"]["tools"]
        .as_array()
        .ok_or("no tools")?
        .iter()
        .map(|entry| entry["name"].as_str())
        .collect::<Vec<_>>();
    assert_eq!(names, [Some("list_agents"), Some("get_agent")]);
    for call in [
        tool(
            "call_agent",
            json!({"agentId":"code-agent","message":"hello"}),
        ),
        tool("list_tools", json!({})),
        tool("get_agent", json!({"agentId":"../tools"})),
    ] {
        assert_eq!(rpc(&router, path, call).await?["error"]["code"], -32602);
    }
    let agents = rpc(
        &router,
        path,
        tool("list_agents", json!({"query":"CODE-AGENT"})),
    )
    .await?;
    assert!(
        agents["result"]["structuredContent"]["agents"]
            .as_array()
            .is_some_and(|items| items.iter().any(|a| a["id"] == "code-agent")),
        "{agents}"
    );
    let info = rpc(
        &router,
        path,
        tool("get_agent", json!({"agentId":"code-agent"})),
    )
    .await?;
    assert_eq!(
        info["result"]["structuredContent"]["name"], "Code Agent",
        "{info}"
    );
    Ok(())
}

#[tokio::test]
async fn executes_native_tool_and_reads_processor_result_through_new_router() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(
        &fx,
        mount(
            router_for(&fx).await?,
            Settings::new(None, ORIGIN, None, false, false),
        ),
        PROJECT,
    )
    .await?;
    let path = "/api/mcp";
    let call = tool(
        "call_tool",
        json!({"toolId":"list-available-agents","data":{}}),
    );
    assert_eq!(
        rpc(&router, "/api/mcp?readonly=1", call.clone()).await?["error"]["code"],
        -32602
    );
    let listing = rpc(&router, path, call).await?;
    assert_eq!(listing["result"]["isError"], false);
    let unknown = rpc(&router, path, tool("missing_tool", json!({}))).await?;
    assert_eq!(unknown["error"]["code"], -32602);
    assert_eq!(unknown["error"]["message"], "Unknown tool: missing_tool");
    assert!(
        listing["result"]["structuredContent"]["agents"]
            .as_array()
            .is_some_and(|items| items.iter().any(|a| a["id"] == "code-agent")),
        "{listing}"
    );
    let workflow = "code-agent-output-processor";
    let input = json!({"phase":"outputStep","messages":[],"systemMessages":[],"stepNumber":9});
    let started = rpc(
        &router,
        path,
        tool(
            "start_workflow",
            json!({"workflowId":workflow,"inputData":input}),
        ),
    )
    .await?;
    let run = &started["result"]["structuredContent"];
    assert_eq!(run["status"], "success", "{started}");
    assert_eq!(run["result"]["stepNumber"], 9);
    let id = run["runId"].as_str().ok_or("no generated run id")?;
    let fresh = in_project(
        &fx,
        mount(
            router_for(&fx).await?,
            Settings::new(None, ORIGIN, None, true, false),
        ),
        PROJECT,
    )
    .await?;
    let detail = rpc(
        &fresh,
        path,
        tool(
            "get_workflow_run",
            json!({"workflowId":workflow,"runId":id}),
        ),
    )
    .await?;
    let stored = &detail["result"]["structuredContent"];
    assert_eq!(stored["payload"], input, "{detail}");
    assert_eq!(stored["result"], run["result"]);
    Ok(())
}

#[tokio::test]
async fn credential_authenticates_projectless_handshake_ping_and_tool_listing() -> TestResult {
    let fx = fixture().await?;
    seed_mcp_credential(&fx, PROJECT, None).await?;
    let router = with_mcp_credential(
        mount(
            router_for(&fx).await?,
            Settings::new(None, ORIGIN, None, false, false),
        ),
        PROJECT,
    )?;
    for (id, method, params) in [
        (
            1,
            "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"native","version":"1"}}),
        ),
        (2, "ping", json!({})),
        (3, "tools/list", json!({})),
    ] {
        let reply = rpc(
            &router,
            "/api/mcp",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
        )
        .await?;
        assert!(reply.get("result").is_some(), "{method}: {reply}");
        assert!(reply.get("error").is_none(), "{method}: {reply}");
    }
    let unauthenticated = mount(
        router_for(&fx).await?,
        Settings::new(Some(TOKEN), ORIGIN, None, false, false),
    );
    let (status, headers, _) = raw(
        &unauthenticated,
        Method::POST,
        "/api/mcp",
        Some(json!({"jsonrpc":"2.0","id":4,"method":"ping"})),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.contains_key(header::WWW_AUTHENTICATE));
    Ok(())
}
