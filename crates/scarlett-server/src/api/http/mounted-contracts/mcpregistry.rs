use super::*;

#[tokio::test]
async fn stored_default_project_scopes_rest_without_a_header() -> TestResult {
    let fx = fixture().await?;
    seed_mcp_project(&fx, "local", PROJECT).await?;
    seed_mcp_credential(&fx, PROJECT, Some(uuid::Uuid::parse_str(PROJECT)?)).await?;
    let router = with_mcp_credential(
        mount(
            router_for(&fx).await?,
            Settings::new(None, ORIGIN, None, false, false),
        ),
        PROJECT,
    )?;
    let (status, _, bytes) = raw_project(&router, Method::GET, "/api/mcp/v0/servers", None, None).await?;
    let listing: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["servers"][0]["id"], "scarlett");
    let (status, _, bytes) = raw_project(&router, Method::GET, "/api/mcp/scarlett/tools", None, None).await?;
    let tools: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::OK, "{tools}");
    Ok(())
}

#[tokio::test]
async fn configured_operator_with_deleted_project_is_not_found() -> TestResult {
    let fx = fixture().await?;
    let settings = Settings::new(Some(TOKEN), ORIGIN, None, false, false)
        .and_then(|settings| settings.with_operator_project(Some(PROJECT)));
    let router = mount(router_for(&fx).await?, settings);
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/api/mcp")
        .header(header::HOST, "localhost:4111")
        .header(header::ORIGIN, ORIGIN)
        .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string(),
        ))?;
    let response = router.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
    assert_eq!(body["code"], "project_not_found", "{body}");
    Ok(())
}

#[tokio::test]
async fn configured_native_mcp_server_registry_tools_and_resources() -> TestResult {
    let fx = fixture().await?;
    let unmounted_router = router_for(&fx).await?;
    let router = in_project(
        &fx,
        mount(
            unmounted_router.clone(),
            Settings::new(None, ORIGIN, None, false, false),
        ),
        PROJECT,
    )
    .await?;

    let (status, listing) = send(&router, Method::GET, "/api/mcp/v0/servers", None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["total_count"], 1);
    assert_eq!(listing["servers"][0]["id"], "scarlett");
    assert_eq!(listing["servers"][0]["name"], "Scarlett");
    assert_eq!(
        listing["servers"][0]["transports"],
        json!(["streamable-http", "sse"])
    );

    let (status, detail) = send(&router, Method::GET, "/api/mcp/v0/servers/scarlett", None).await?;
    assert_eq!(status, StatusCode::OK, "{detail}");
    assert_eq!(
        detail["version_detail"]["version"],
        env!("CARGO_PKG_VERSION")
    );

    let (status, tools) = send(&router, Method::GET, "/api/mcp/scarlett/tools", None).await?;
    assert_eq!(status, StatusCode::OK, "{tools}");
    assert!(
        tools["tools"]
            .as_array()
            .is_some_and(|tools| tools.iter().any(|tool| tool["id"] == "list_agents"))
    );
    assert!(
        tools["tools"]
            .as_array()
            .is_some_and(|tools| { tools.iter().all(|tool| tool.get("annotations").is_none()) })
    );

    let (status, descriptor) = send(
        &router,
        Method::GET,
        "/api/mcp/scarlett/tools/list_agents",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{descriptor}");
    assert_eq!(descriptor["name"], "list_agents");
    assert!(descriptor.get("annotations").is_none());
    let protocol_tools = rpc(
        &router,
        "/api/mcp",
        json!({"jsonrpc":"2.0","method":"tools/list","id":1}),
    )
    .await?;
    assert!(
        protocol_tools["result"]["tools"]
            .as_array()
            .is_some_and(|tools| {
                tools.iter().any(|tool| {
                    tool["name"] == "list_agents" && tool["annotations"]["readOnlyHint"] == true
                }) && tools.iter().any(|tool| {
                    tool["name"] == "cancel_workflow_run"
                        && tool["annotations"]["readOnlyHint"] == false
                        && tool["annotations"]["destructiveHint"] == true
                })
            })
    );

    let (status, execution) = send(
        &router,
        Method::POST,
        "/api/mcp/scarlett/tools/list_agents/execute",
        Some(json!({"data":{"query":"CODE-AGENT"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{execution}");
    assert!(
        execution["result"]["agents"]
            .as_array()
            .is_some_and(|agents| agents.iter().any(|agent| agent["id"] == "code-agent"))
    );

    let (status, resources) =
        send(&router, Method::GET, "/api/mcp/scarlett/resources", None).await?;
    assert_eq!(status, StatusCode::OK, "{resources}");
    assert_eq!(resources, json!({"resources":[]}));

    let (status, missing_resource) = send(
        &router,
        Method::POST,
        "/api/mcp/scarlett/resources/read",
        Some(json!({"uri":"ui://not-configured"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_resource}");
    assert_eq!(
        missing_resource["error"],
        "Resource 'ui://not-configured' not found on server 'scarlett'"
    );
    assert_eq!(listing["servers"][0], detail);
    for query in ["page=1&perPage=1", "offset=1&limit=1"] {
        let (status, page) = send(
            &router,
            Method::GET,
            &format!("/api/mcp/v0/servers?{query}"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert_eq!(page, json!({"servers":[],"total_count":1,"next":null}));
    }
    let (status, version) = send(
        &router,
        Method::GET,
        "/api/mcp/v0/servers/scarlett?version=missing",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{version}");
    assert!(
        version["error"]
            .as_str()
            .is_some_and(|e| e.contains("not version 'missing'"))
    );
    let scoped = rpc(
        &router,
        "/api/mcp/scarlett/mcp",
        tool("get_agent", json!({"agentId":"code-agent"})),
    )
    .await?;
    assert_eq!(scoped["result"]["structuredContent"]["name"], "Code Agent");
    let (status, invalid) = send(
        &router,
        Method::POST,
        "/api/mcp/scarlett/tools/get_agent/execute",
        Some(json!({"data":{}})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid}");
    assert_eq!(invalid["error"], "Invalid params");
    let (status, other) = send(&router, Method::GET, "/api/mcp/another/tools", None).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{other}");
    assert_eq!(other["error"], "MCP server with ID 'another' not found");
    let unmounted_router = mcp_authenticated(&fx, unmounted_router, PROJECT).await?;
    let (status, retired) = send(
        &unmounted_router,
        Method::GET,
        "/api/mcp/scarlett/tools",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{retired}");
    assert_eq!(retired["error"], "MCP server with ID 'scarlett' not found");
    Ok(())
}

#[tokio::test]
async fn registered_server_distinguishes_an_unknown_item_from_an_unknown_server() -> TestResult {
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
    let (status, events) = send(&router, Method::GET, "/api/mcp/scarlett/events", None).await?;
    assert_eq!(status, StatusCode::OK, "{events}");
    assert_eq!(events["events"].as_array().map(Vec::len), Some(5));
    assert_eq!(events["testEmit"], false);
    let (status, tasks) = send(
        &router,
        Method::GET,
        "/api/mcp/scarlett/tasks?status=working",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{tasks}");
    assert_eq!(tasks["tasks"], json!([]));
    assert_eq!(tasks["surfaces"][0]["name"], "start_workflow");
    for (path, body, expected) in [
        ("events/item/poll", json!({}), "Event not found"),
        ("events/item/stream", json!({}), "Event not found"),
        ("events/item/emit", json!({"data":{}}), "Not Found"),
        ("tasks/find", json!({"taskId":"missing"}), "Task not found"),
        ("tasks/key/cancel", json!({}), "Task not found"),
        (
            "tasks/key/input",
            json!({"inputResponses":{}}),
            "Task not found",
        ),
    ] {
        let (status, reply) = send(
            &router,
            Method::POST,
            &format!("/api/mcp/scarlett/{path}"),
            Some(body),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {reply}");
        assert_eq!(reply["error"], expected, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn protected_registry_enforces_operator_token_origin_and_read_only_on_both_transports()
-> TestResult {
    let fx = fixture().await?;
    let router = mount(
        router_for(&fx).await?,
        Settings::new(Some(TOKEN), ORIGIN, None, true, false)
            .and_then(|settings| settings.with_operator_project(Some(PROJECT))),
    );
    for (method, path) in [
        (Method::GET, "/api/mcp/v0/servers"),
        (Method::GET, "/api/mcp/v0/servers/scarlett"),
        (Method::GET, "/api/mcp/scarlett/tools"),
        (Method::POST, "/api/mcp/scarlett/mcp"),
        (Method::POST, "/api/mcp/scarlett/tools/get_agent/execute"),
    ] {
        let (status, headers, _) = raw(&router, method, path, None).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(
            headers[header::WWW_AUTHENTICATE],
            format!("Bearer resource_metadata=\"{ORIGIN}{META}/api/mcp\"")
        );
    }
    for path in [
        "/api/mcp/scarlett/tools/get_agent/execute",
        "/api/mcp/v0/servers",
        "/api/mcp/builtin",
    ] {
        let req = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(if path.ends_with("execute") {
                Method::POST
            } else {
                Method::GET
            })
            .uri(path)
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, ORIGIN)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"data":{"agentId":"code-agent"}}).to_string(),
            ))?;
        let response = router.clone().oneshot(req).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(
            response.headers()[header::WWW_AUTHENTICATE],
            format!("Bearer resource_metadata=\"{ORIGIN}{META}/api/mcp\"")
        );
    }
    seed_mcp_project(&fx, "local", PROJECT).await?;
    seed_mcp_credential(&fx, PROJECT, None).await?;
    let credential = with_mcp_credential(router.clone(), PROJECT)?;
    for name in ["call_agent", "get_agent"] {
        let expected = if name == "call_agent" { 500 } else { 200 };
        let req = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri(format!("/api/mcp/scarlett/tools/{name}/execute?readonly=0"))
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, ORIGIN)
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", mcp_credential_token(PROJECT)),
            )
            .header("x-scarlett-project", PROJECT)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"data":{"agentId":"code-agent"}}).to_string(),
            ))?;
        let response = credential.clone().oneshot(req).await?;
        assert_eq!(response.status().as_u16(), expected, "{name}");
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await?)?;
        if expected == 200 {
            assert_eq!(body["result"]["name"], "Code Agent");
        }
        if expected == 500 {
            assert_eq!(body["error"], "Unknown tool: call_agent");
        }
    }
    for (origin, token, expected) in [
        ("https://another.example", TOKEN, 401),
        (ORIGIN, "wrong", 401),
        (ORIGIN, TOKEN, 200),
    ] {
        for path in ["/api/mcp", "/api/mcp/scarlett/mcp"] {
            let req = Request::builder()
                .extension(crate::connection_metadata::loopback())
                .method(Method::POST)
                .uri(format!("{path}?readonly=0"))
                .header(header::HOST, "localhost:4111")
                .header(header::ORIGIN, origin)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    tool("get_agent", json!({"agentId":"code-agent"})).to_string(),
                ))?;
            let response = router.clone().oneshot(req).await?;
            assert_eq!(
                response.status().as_u16(),
                expected,
                "{path} {origin} {token}"
            );
            if expected == 200 {
                let body: Value =
                    serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await?)?;
                assert_eq!(body["result"]["isError"], false, "{body}");
                assert_eq!(body["result"]["structuredContent"]["name"], "Code Agent", "{body}");
            }
        }
    }
    for path in ["/api/mcp/", "/api/mcp/scarlett/mcp/", "/api/mcp/other"] {
        let req = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri(path)
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, ORIGIN)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string(),
            ))?;
        let response = router.clone().oneshot(req).await?;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{path}");
    }
    for path in ["/%61pi/mcp", "/%61pi/mcp/scarlett/mcp"] {
        let req = Request::builder()
            .extension(crate::connection_metadata::loopback())
            .method(Method::POST)
            .uri(path)
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, ORIGIN)
            .header(header::AUTHORIZATION, format!("Bearer {TOKEN}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string(),
            ))?;
        let response = crate::units::route_on_hono_path(req);
        let response = router.clone().oneshot(response).await?;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    Ok(())
}
