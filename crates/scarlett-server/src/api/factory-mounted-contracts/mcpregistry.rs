use super::*;

#[tokio::test]
async fn configured_native_mcp_server_registry_tools_and_resources() -> TestResult {
    let fx = fixture().await?;
    let unmounted_router = router_for(&fx).await?;
    let router = crate::units::builtin_mcp::mount(
        unmounted_router.clone(),
        crate::units::builtin_mcp::Settings::new(None, "http://localhost:4111", None, false, false),
    );

    let (status, listing) = send(&router, Method::GET, "/api/mcp/v0/servers", None).await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(listing["total_count"], 1);
    assert_eq!(listing["servers"][0]["id"], "scarlett");
    assert_eq!(listing["servers"][0]["name"], "Scarlett");
    assert_eq!(
        listing["servers"][0]["transports"],
        json!(["streamable-http"])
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
    assert_eq!(status, StatusCode::NOT_IMPLEMENTED, "{missing_resource}");
    assert_eq!(
        missing_resource["error"],
        "Server 'scarlett' does not support reading resources"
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
async fn registered_server_distinguishes_empty_capabilities_from_an_unknown_server() -> TestResult {
    let fx = fixture().await?;
    let router = mount(
        router_for(&fx).await?,
        Settings::new(None, ORIGIN, None, false, false),
    );
    let (status, events) = send(&router, Method::GET, "/api/mcp/scarlett/events", None).await?;
    assert_eq!(status, StatusCode::OK, "{events}");
    assert_eq!(events["events"], json!([]));
    let (status, tasks) = send(
        &router,
        Method::GET,
        "/api/mcp/scarlett/tasks?status=working",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{tasks}");
    assert_eq!(tasks, json!({"tasks":[],"surfaces":[]}));
    for (path, body, expected) in [
        ("events/item/poll", json!({}), "Event not found"),
        ("events/item/stream", json!({}), "Event not found"),
        (
            "events/item/emit",
            json!({"data":{}}),
            if events["testEmit"] == true {
                "Event not found"
            } else {
                "Not Found"
            },
        ),
        ("tasks/find", json!({"taskId":"missing"}), "Task not found"),
        ("tasks/key/cancel", json!({}), "Task not found"),
        (
            "tasks/key/input",
            json!({"inputResponses":{}}),
            "Task not found",
        ),
        (
            "sse",
            json!({}),
            "Legacy SSE transport is unavailable for MCP v2 servers",
        ),
        (
            "messages",
            json!({}),
            "Legacy SSE transport is unavailable for MCP v2 servers",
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
        Settings::new(Some(TOKEN), ORIGIN, None, true, false),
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
    for (origin, token, name, expected) in [
        ("https://another.example", TOKEN, "get_agent", 401),
        (ORIGIN, "wrong", "get_agent", 401),
        (ORIGIN, TOKEN, "call_agent", 404),
        (ORIGIN, TOKEN, "get_agent", 200),
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/mcp/scarlett/tools/{name}/execute?readonly=0"))
            .header(header::HOST, "localhost:4111")
            .header(header::ORIGIN, origin)
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"data":{"agentId":"code-agent"}}).to_string(),
            ))?;
        let response = router.clone().oneshot(req).await?;
        assert_eq!(response.status().as_u16(), expected, "{name}");
        let body: Value =
            serde_json::from_slice(&to_bytes(response.into_body(), 1_048_576).await?)?;
        if expected == 200 {
            assert_eq!(body["result"]["name"], "Code Agent");
        }
        if expected == 404 {
            assert_eq!(
                body["error"],
                "Tool with ID 'call_agent' not found on MCP server 'scarlett'"
            );
        }
    }
    Ok(())
}
