use super::*;
use scarlett_runtime::artifacts::{ArtifactStore, access::AuthorizedAccess};

const CARD: &str = "/api/mcp/server-card";
const PROJECT_REPOSITORY: &str = "e7100000-0000-4000-8000-000000000001";

async fn card(
    router: &Router,
    method: Method,
    etag: Option<&str>,
) -> TestResult<(StatusCode, HeaderMap, Bytes)> {
    let mut request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(CARD)
        .header(header::HOST, "mcp.example.com")
        .header(header::ORIGIN, "https://client.example");
    if let Some(etag) = etag {
        request = request.header(header::IF_NONE_MATCH, etag);
    }
    let response = router.clone().oneshot(request.body(Body::empty())?).await?;
    let (parts, body) = response.into_parts();
    Ok((
        parts.status,
        parts.headers,
        to_bytes(body, 64 * 1024).await?,
    ))
}

#[tokio::test]
async fn the_server_card_is_public_cacheable_and_switchable() -> TestResult {
    let fx = fixture().await?;
    let base = router_for(&fx).await?;
    let settings = || Settings::new(Some(TOKEN), "https://mcp.example.com", None, false, false);
    let router = mount(base.clone(), settings());
    let (status, headers, bytes) = card(&router, Method::GET, None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers[header::CONTENT_TYPE],
        "application/mcp-server-card+json"
    );
    assert_eq!(headers[header::CACHE_CONTROL], "public, max-age=3600");
    assert_eq!(headers[header::ACCESS_CONTROL_ALLOW_ORIGIN], "*");
    assert_eq!(headers[header::ACCESS_CONTROL_EXPOSE_HEADERS], "ETag");
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes)?,
        json!({
            "$schema":"https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json",
            "name":"com.example.mcp/scarlett",
            "version":env!("CARGO_PKG_VERSION"),
            "description":"Scarlett server exposing agents, workflows, and tools over MCP",
            "title":"Scarlett",
            "remotes":[{
                "type":"streamable-http",
                "url":"https://mcp.example.com/api/mcp",
                "supportedProtocolVersions":[
                    "2026-07-28","2025-11-25","2025-06-18","2025-03-26","2024-11-05","2024-10-07"
                ]
            }]
        })
    );

    let etag = headers[header::ETAG].to_str()?.to_owned();
    for tag in [etag.clone(), format!("\"other\", W/{etag}")] {
        let (status, _, bytes) = card(&router, Method::GET, Some(&tag)).await?;
        assert_eq!(
            (status, bytes.len()),
            (StatusCode::NOT_MODIFIED, 0),
            "{tag}"
        );
    }
    let (status, headers, bytes) = card(&router, Method::HEAD, None).await?;
    assert_eq!((status, bytes.len()), (StatusCode::OK, 0));
    assert_eq!(headers[header::ETAG], etag);
    let (status, headers, _) = card(&router, Method::POST, None).await?;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(headers[header::ALLOW], "GET, HEAD, OPTIONS");
    let (status, headers, _) = card(&router, Method::OPTIONS, None).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(headers[header::ACCESS_CONTROL_MAX_AGE], "3600");

    let hidden = mount(
        base.clone(),
        settings().map(|settings| {
            settings.hosted_with(HostOptions {
                card: false,
                ..HostOptions::default()
            })
        }),
    );
    for router in [&hidden, &base] {
        let (status, _, bytes) = card(router, Method::GET, None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes)?,
            json!({"error":"Not Found"})
        );
    }
    Ok(())
}

#[tokio::test]
async fn both_transport_paths_serve_the_same_handshake_catalogue_and_calls() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(
        &fx,
        hosted(router_for(&fx).await?, HostOptions::default()),
        PROJECT,
    )
    .await?;
    for path in ["/api/mcp", "/api/mcp/scarlett/mcp"] {
        for (asked, agreed) in [
            ("2025-11-25", "2025-11-25"),
            ("2024-10-07", "2024-10-07"),
            ("1999-01-01", "2025-11-25"),
        ] {
            let reply = rpc(
                &router,
                path,
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                    "protocolVersion":asked,"capabilities":{},"clientInfo":{"name":"t","version":"1"}
                }}),
            )
            .await?;
            assert_eq!(
                reply,
                json!({"jsonrpc":"2.0","id":1,"result":{
                    "protocolVersion":agreed,
                    "capabilities":{
                        "tools":{"listChanged":false},
                        "resources":{"listChanged":false,"subscribe":false}
                    },
                    "serverInfo":{"name":"Scarlett","version":env!("CARGO_PKG_VERSION")}
                }}),
                "{path} {asked}"
            );
        }
        let listed = rpc(
            &router,
            path,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        )
        .await?;
        let names = listed["result"]["tools"]
            .as_array()
            .ok_or("no tools")?
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "list_agents",
                "get_agent",
                "call_agent",
                "list_workflows",
                "get_workflow",
                "start_workflow",
                "get_workflow_run",
                "cancel_workflow_run",
                "resume_workflow_run",
                "list_tools",
                "get_tool",
                "call_tool"
            ],
            "{path}"
        );
        let called = rpc(
            &router,
            path,
            tool("get_agent", json!({"agentId":"code-agent"})),
        )
        .await?;
        assert_eq!(called["result"]["isError"], false);
        assert_eq!(called["result"]["structuredContent"]["name"], "Code Agent");
        let resources = rpc(
            &router,
            path,
            json!({"jsonrpc":"2.0","id":3,"method":"resources/list"}),
        )
        .await?;
        assert_eq!(resources["result"], json!({"resources":[]}));
    }
    Ok(())
}

#[tokio::test]
async fn claimless_modern_initialize_is_rejected_instead_of_using_legacy_fallback() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(
        &fx,
        hosted(router_for(&fx).await?, HostOptions::default()),
        PROJECT,
    )
    .await?;
    for path in ["/api/mcp", "/api/mcp/scarlett/mcp"] {
        let (status, reply) = send(
            &router,
            Method::POST,
            path,
            Some(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":MODERN,"capabilities":{},"clientInfo":{"name":"t","version":"1"}
            }})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {reply}");
        assert_eq!(
            reply["error"],
            json!({
                "code":-32022,
                "message":format!("Unsupported protocol version: {MODERN}"),
                "data":{"supported":[MODERN],"requested":MODERN}
            }),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn served_legacy_initialize_still_negotiates_without_modern_headers() -> TestResult {
    let fx = fixture().await?;
    let router = in_project(
        &fx,
        hosted(router_for(&fx).await?, HostOptions::default()),
        PROJECT,
    )
    .await?;
    for path in ["/api/mcp", "/api/mcp/scarlett/mcp"] {
        let (status, reply) = send(
            &router,
            Method::POST,
            path,
            Some(json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"1"}
            }})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{path} {reply}");
        assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
    }
    Ok(())
}

#[tokio::test]
async fn the_current_revision_needs_its_headers_and_answers_every_list_call() -> TestResult {
    let fx = fixture().await?;
    let base = router_for(&fx).await?;
    let router = in_project(&fx, hosted(base.clone(), HostOptions::default()), PROJECT).await?;
    let meta = json!({"io.modelcontextprotocol/serverInfo":{
        "name":"Scarlett","version":env!("CARGO_PKG_VERSION")
    }});
    let (status, found) = modern(&router, "server/discover", None, json!({}), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{found}");
    assert_eq!(
        found,
        json!({"jsonrpc":"2.0","id":7,"result":{
            "supportedVersions":[MODERN],
            "capabilities":{
                "tools":{"listChanged":false},
                "resources":{"listChanged":false,"subscribe":false},
                "extensions":{
                    "io.modelcontextprotocol/events":{},
                    "io.modelcontextprotocol/tasks":{}
                }
            },
            "resultType":"complete",
            "ttlMs":0,
            "cacheScope":"private",
            "_meta":meta
        }})
    );
    let read_only = in_project(
        &fx,
        mount(base, Settings::new(None, ORIGIN, None, true, false)),
        PROJECT,
    )
    .await?;
    let (_, narrowed) = modern(&read_only, "server/discover", None, json!({}), json!({})).await?;
    assert_eq!(
        narrowed["result"]["capabilities"]["extensions"],
        json!({"io.modelcontextprotocol/events":{}})
    );
    let (status, refused) = modern(
        &read_only,
        "tasks/get",
        Some("any"),
        json!({}),
        json!({"taskId":"any"}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        refused["error"],
        json!({"code":-32601,"message":"Method not found"})
    );

    let (status, called) = modern(
        &router,
        "tools/call",
        Some("get_agent"),
        json!({}),
        json!({"name":"get_agent","arguments":{"agentId":"code-agent"}}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{called}");
    assert_eq!(called["result"]["resultType"], "complete");
    assert_eq!(called["result"]["structuredContent"]["name"], "Code Agent");

    let params = json!({"name":"get_agent","arguments":{"agentId":"code-agent"}});
    for (removed, changed, message) in [
        (
            Some("mcp-protocol-version"),
            None,
            "Missing required MCP-Protocol-Version header",
        ),
        (
            Some("mcp-method"),
            None,
            "Missing required Mcp-Method header",
        ),
        (Some("mcp-name"), None, "Missing required Mcp-Name header"),
        (
            None,
            Some(("mcp-method", "tools/list")),
            "Mcp-Method header 'tools/list' does not match the request's 'tools/call'",
        ),
        (
            None,
            Some(("mcp-name", "call_agent")),
            "Mcp-Name header does not match the request's 'get_agent'",
        ),
    ] {
        let mut request = modern_request(
            "/api/mcp",
            "tools/call",
            Some("get_agent"),
            json!({}),
            params.clone(),
        )?;
        if let Some(name) = removed {
            request.headers_mut().remove(name);
        }
        if let Some((name, value)) = changed {
            request.headers_mut().insert(name, value.parse()?);
        }
        let response = router.clone().oneshot(request).await?;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{message}");
        let body: Value = serde_json::from_slice(&to_bytes(response.into_body(), 65536).await?)?;
        assert_eq!(body["error"], json!({"code":-32020,"message":message}));
    }
    Ok(())
}

async fn link_repository(pool: &sqlx::PgPool) -> TestResult {
    for (id, name) in [(PROJECT, "Mine"), (OTHER_PROJECT, "Other")] {
        sqlx::query("INSERT INTO projects (id, org_id, created_by, name, created_at, updated_at) VALUES ($1::uuid, 'local', 'local', $2, now(), now())")
            .bind(id)
            .bind(name)
            .execute(pool)
            .await?;
    }
    sqlx::query("INSERT INTO factory_project_source_control_connections (id, factory_project_id, integration_id, installation_id, created_by_user_id, created_at) VALUES ('d7100000-0000-4000-8000-000000000001', $1, 'github', 'b7100000-0000-4000-8000-000000000001', 'local', now())")
        .bind(PROJECT)
        .execute(pool)
        .await?;
    sqlx::query("INSERT INTO factory_project_repositories (id, connection_id, repository_id, branch, position, in_environment, last_build_status, created_at, updated_at) VALUES ($1::uuid, 'd7100000-0000-4000-8000-000000000001', 'c7100000-0000-4000-8000-000000000001', 'main', 1, true, 'configured', now(), now())")
        .bind(PROJECT_REPOSITORY)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn resources_list_and_read_only_the_projects_own_artifacts() -> TestResult {
    let fx = fixture().await?;
    link_repository(&fx.pool).await?;
    let directory = tempfile::tempdir()?;
    let store = ArtifactStore::open(directory.path())?;
    let unlinked = AuthorizedAccess::for_verified_project("local", PROJECT, None)?;
    let linked =
        AuthorizedAccess::for_verified_project("local", PROJECT, Some(PROJECT_REPOSITORY))?;
    let other = AuthorizedAccess::for_verified_project("local", OTHER_PROJECT, None)?;
    let foreign = AuthorizedAccess::for_verified_project("other-org", PROJECT, None)?;
    let text = store.put_scoped(&unlinked, b"release notes")?;
    let binary = store.put_scoped(&linked, &[0xff, 0x00, 0x01])?;
    let large = store.put_scoped(&linked, &vec![b'x'; 1_048_577])?;
    let elsewhere = store.put_scoped(&other, b"another project")?;
    let abroad = store.put_scoped(&foreign, b"another organization")?;

    let (base, router_pool) = base_with_pool(&fx).await?;
    let server = || {
        hosted(
            base.clone(),
            HostOptions {
                artifact_store: Some(directory.path().to_owned()),
                ..HostOptions::default()
            },
        )
    };
    let router = in_project(&fx, server(), PROJECT).await?;
    let list = "/api/mcp/scarlett/resources";
    let read = "/api/mcp/scarlett/resources/read";
    let uri = |digest: &str| format!("scarlett://artifact/{digest}");
    let mut expected = [(&text, 13), (&binary, 3), (&large, 1_048_577)];
    expected.sort();
    let expected = expected
        .iter()
        .map(|(digest, bytes)| {
            json!({
                "uri":uri(digest),
                "name":digest,
                "description":format!("Artifact {digest} ({bytes} bytes)"),
                "mimeType":"application/octet-stream"
            })
        })
        .collect::<Vec<_>>();
    let (status, listed) = send(&router, Method::GET, list, None).await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    assert_eq!(listed, json!({"resources":expected}));

    let restarted = in_project(&fx, server(), PROJECT).await?;
    for (digest, field, value) in [(&text, "text", "release notes"), (&binary, "blob", "/wAB")] {
        let (status, content) = send(
            &restarted,
            Method::POST,
            read,
            Some(json!({"uri":uri(digest)})),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{content}");
        assert_eq!(
            content,
            json!({"contents":[{
                "uri":uri(digest),"mimeType":"application/octet-stream",(field):value
            }]})
        );
    }
    let (status, refused) = send(
        &router,
        Method::POST,
        read,
        Some(json!({"uri":uri(&large)})),
    )
    .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        refused["error"],
        format!(
            "Resource '{}' is 1048577 bytes; the limit is 1048576 bytes",
            uri(&large)
        )
    );
    let unknown = "0".repeat(64);
    for target in [
        uri(&elsewhere),
        uri(&abroad),
        uri(&unknown),
        uri("../objects"),
        format!("file:///{text}"),
    ] {
        let (status, missing) =
            send(&router, Method::POST, read, Some(json!({"uri":target}))).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
        assert_eq!(
            missing["error"],
            format!("Resource '{target}' not found on server 'scarlett'")
        );
        let (_, missing) = modern(
            &router,
            "resources/read",
            Some(&target),
            json!({}),
            json!({"uri":target}),
        )
        .await?;
        assert_eq!(missing["error"]["code"], -32602);
        assert_eq!(missing["error"]["data"], json!({"uri":target}));
    }
    let (_, own) = send(
        &in_project(&fx, server(), OTHER_PROJECT).await?,
        Method::GET,
        list,
        None,
    )
    .await?;
    assert_eq!(own["resources"].as_array().map(Vec::len), Some(1));
    assert_eq!(own["resources"][0]["name"], elsewhere);

    for (method, path, body) in [
        (Method::GET, list, None),
        (Method::POST, read, Some(json!({"uri":uri(&text)}))),
    ] {
        let unscoped = mcp_authenticated(&fx, server(), PROJECT).await?;
        let (status, _, bytes) = raw_project(&unscoped, method, path, None, body).await?;
        let refused: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(refused["code"], "project_required");
    }
    router_pool.close().await;
    for (method, path, body) in [
        (Method::GET, list, None),
        (Method::POST, read, Some(json!({"uri":uri(&text)}))),
    ] {
        let (status, failed) = send(&router, method, path, body).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        assert_eq!(failed, json!({"error":"Project data is unavailable"}));
    }
    Ok(())
}
