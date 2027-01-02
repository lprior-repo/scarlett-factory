use super::*;
use crate::units::builtin_mcp::{HostOptions, Settings, mount};

#[path = "mcpparity.rs"]
mod parity;
#[path = "mcpparityevents.rs"]
mod parity_events;
#[path = "mcpparitytasks.rs"]
mod parity_tasks;
#[path = "mcpregistry.rs"]
mod registry;

const TOKEN: &str = "example-local-test-token-1234567890";
const META: &str = "/.well-known/oauth-protected-resource";
const ORIGIN: &str = "http://localhost:4111";
const PROJECT: &str = "a7100000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "a7100000-0000-4000-8000-000000000002";
const MODERN: &str = "2026-07-28";

/// Seeds the project the request names, then attaches the same header a real
/// client sends. No project identity is injected through request extensions:
/// production parses and verifies this header on every call.
async fn seed_project(fx: &Fixture, org_id: &str, project: &str) -> TestResult {
    sqlx::query(
        "INSERT INTO factory_projects (id, org_id, created_by, name, created_at, updated_at) \
         VALUES ($1::uuid, $2, 'local', 'MCP contract project', now(), now()) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(project)
    .bind(org_id)
    .execute(&fx.pool)
    .await?;
    Ok(())
}

async fn in_project(fx: &Fixture, router: Router, project: &str) -> TestResult<Router> {
    seed_project(fx, "local", project).await?;
    let project = axum::http::HeaderValue::from_str(project)?;
    Ok(router.layer(axum::middleware::map_request(
        move |mut request: Request<Body>| {
            let project = project.clone();
            async move {
                request.headers_mut().insert("x-scarlett-project", project);
                request
            }
        },
    )))
}

pub(super) async fn base_with_pool(fx: &Fixture) -> TestResult<(Router, sqlx::PgPool)> {
    let storage =
        crate::units::factory_scarlett_api_agent_controller::test_support::storage_at(&fx.url);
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
    let descriptor = send(&router, Method::GET, "/api/mcp/builtin", None)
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
async fn negotiated_catalogue_narrows_both_listing_and_execution() -> TestResult {
    let fx = fixture().await?;
    let router = mount(
        router_for(&fx).await?,
        Settings::new(None, ORIGIN, None, true, false),
    );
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
    let router = mount(
        router_for(&fx).await?,
        Settings::new(None, ORIGIN, None, false, false),
    );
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
    let fresh = mount(
        router_for(&fx).await?,
        Settings::new(None, ORIGIN, None, true, false),
    );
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
