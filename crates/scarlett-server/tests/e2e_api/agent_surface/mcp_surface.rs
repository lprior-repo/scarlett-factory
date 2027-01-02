use serde_json::json;

use crate::e2e_support::{Caller, Stack};

use super::expect;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn bearer() -> String {
    format!("Bearer {TOKEN}")
}

async fn enabled_stack() -> anyhow::Result<Stack> {
    Stack::start_with(vec![(
        "SCARLETT_MCP_BEARER_TOKEN".to_owned(),
        TOKEN.to_owned(),
    )])
    .await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn mcp_surface_is_closed_without_a_configured_token() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let local = Caller::local();

    let root = stack.get(&local, "/api/mcp").await?;
    expect(&root, 404, "mcp root without token")?;
    anyhow::ensure!(
        root.json == json!({"error":"Not Found"}),
        "unexpected mcp root body: {}",
        root.text
    );

    let posted_root = stack
        .post(&local, "/api/mcp", &json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .await?;
    expect(&posted_root, 404, "mcp root post without token")?;
    anyhow::ensure!(
        posted_root.json == json!({"error":"Not Found"}),
        "unexpected mcp root post body: {}",
        posted_root.text
    );

    let card = stack.get(&local, "/api/mcp/server-card").await?;
    expect(&card, 404, "server card without token")?;
    anyhow::ensure!(
        card.json == json!({"error":"Not Found"}),
        "unexpected server card body: {}",
        card.text
    );

    let posted_card = stack
        .post(&local, "/api/mcp/server-card", &json!({}))
        .await?;
    expect(&posted_card, 404, "server card post without token")?;

    let descriptor = stack.get(&local, "/api/mcp/builtin").await?;
    expect(&descriptor, 200, "builtin descriptor without token")?;
    anyhow::ensure!(
        descriptor.json["enabled"] == false
            && descriptor.json["disabledReason"] == "production-without-auth",
        "unexpected builtin descriptor: {}",
        descriptor.text
    );

    let servers = stack.get(&local, "/api/mcp/v0/servers").await?;
    expect(&servers, 200, "server list without token")?;
    anyhow::ensure!(
        servers.json == json!({"servers":[],"total_count":0,"next":null}),
        "unexpected server list: {}",
        servers.text
    );

    let detail = stack.get(&local, "/api/mcp/v0/servers/scarlett").await?;
    expect(&detail, 404, "server detail without token")?;
    anyhow::ensure!(
        detail.json["error"] == "MCP server with ID 'scarlett' not found",
        "unexpected server detail: {}",
        detail.text
    );

    for path in [
        "/api/mcp/scarlett/events",
        "/api/mcp/scarlett/resources",
        "/api/mcp/scarlett/tasks",
        "/api/mcp/scarlett/tools",
        "/api/mcp/scarlett/tools/list_agents",
    ] {
        let call = stack
            .send(&local, "GET", path, None, "application/json", &[])
            .await?;
        expect(&call, 404, "server scoped read without token")?;
        anyhow::ensure!(
            call.json["error"] == "MCP server with ID 'scarlett' not found",
            "unexpected body for {path}: {}",
            call.text
        );
    }

    let get_mcp = stack
        .send(&local, "GET", "/api/mcp/scarlett/mcp", None, "application/json", &[])
        .await?;
    expect(&get_mcp, 404, "scoped mcp get without token")?;
    anyhow::ensure!(
        get_mcp.json["error"] == "MCP server 'scarlett' not found",
        "unexpected body for scoped mcp get: {}",
        get_mcp.text
    );

    let post_mcp = stack
        .send(
            &local,
            "POST",
            "/api/mcp/scarlett/mcp",
            Some(json!({"jsonrpc":"2.0","id":1,"method":"ping"}).to_string().into_bytes()),
            "application/json",
            &[],
        )
        .await?;
    expect(&post_mcp, 404, "scoped mcp post without token")?;
    anyhow::ensure!(
        post_mcp.json["error"] == "MCP server 'scarlett' not found",
        "unexpected body for scoped mcp post: {}",
        post_mcp.text
    );

    let get_sse = stack
        .send(&local, "GET", "/api/mcp/scarlett/sse", None, "application/json", &[])
        .await?;
    expect(&get_sse, 404, "scoped sse get without token")?;
    anyhow::ensure!(
        get_sse.json["error"] == "MCP server 'scarlett' not found",
        "unexpected body for scoped sse get: {}",
        get_sse.text
    );

    let post_sse = stack
        .send(&local, "POST", "/api/mcp/scarlett/sse", None, "application/json", &[])
        .await?;
    expect(&post_sse, 404, "scoped sse post without token")?;
    anyhow::ensure!(
        post_sse.json["error"] == "MCP server 'scarlett' not found",
        "unexpected body for scoped sse post: {}",
        post_sse.text
    );

    let messages = stack
        .post(&local, "/api/mcp/scarlett/messages", &json!({}))
        .await?;
    expect(&messages, 404, "legacy messages without token")?;
    anyhow::ensure!(
        messages.json["error"] == "MCP server 'scarlett' not found",
        "unexpected messages body: {}",
        messages.text
    );

    let read = stack
        .post(
            &local,
            "/api/mcp/scarlett/resources/read",
            &json!({"uri":"artifact://never-there"}),
        )
        .await?;
    expect(&read, 404, "resource read without token")?;
    anyhow::ensure!(
        read.json["error"] == "MCP server with ID 'scarlett' not found",
        "unexpected resource read body: {}",
        read.text
    );

    let invalid_read = stack
        .post(
            &local,
            "/api/mcp/scarlett/resources/read",
            &json!({"uri":42}),
        )
        .await?;
    expect(&invalid_read, 400, "resource read with non-string uri")?;
    anyhow::ensure!(
        invalid_read.json["error"] == "Invalid request body"
            && invalid_read.json["issues"][0]["field"] == "uri",
        "unexpected resource read validation: {}",
        invalid_read.text
    );

    let polled = stack
        .post(
            &local,
            "/api/mcp/scarlett/events/scarlett.run/poll",
            &json!({"arguments":{}}),
        )
        .await?;
    expect(&polled, 404, "event poll without token")?;
    anyhow::ensure!(
        polled.json["error"] == "MCP server with ID 'scarlett' not found",
        "unexpected event poll body: {}",
        polled.text
    );

    let streamed = stack
        .post(
            &local,
            "/api/mcp/scarlett/events/scarlett.run/stream",
            &json!({"arguments":{}}),
        )
        .await?;
    expect(&streamed, 404, "event stream without token")?;
    anyhow::ensure!(
        streamed.json["error"] == "MCP server with ID 'scarlett' not found",
        "unexpected event stream body: {}",
        streamed.text
    );

    let emitted = stack
        .post(
            &local,
            "/api/mcp/scarlett/events/scarlett.custom/emit",
            &json!({"data":{"hello":"world"}}),
        )
        .await?;
    expect(&emitted, 404, "event emit without token")?;
    anyhow::ensure!(
        emitted.json == json!({"error":"Not Found"}),
        "unexpected emit body: {}",
        emitted.text
    );

    let invalid_emit = stack
        .post(
            &local,
            "/api/mcp/scarlett/events/scarlett.custom/emit",
            &json!({"data":7}),
        )
        .await?;
    expect(&invalid_emit, 400, "event emit with non-object data")?;

    let cancel = stack
        .post(
            &local,
            "/api/mcp/scarlett/tasks/never-run/cancel",
            &json!({}),
        )
        .await?;
    expect(&cancel, 404, "task cancel without token")?;
    anyhow::ensure!(
        cancel.json["error"] == "MCP server with ID 'scarlett' not found",
        "unexpected task cancel body: {}",
        cancel.text
    );

    let input = stack
        .post(
            &local,
            "/api/mcp/scarlett/tasks/never-run/input",
            &json!({"inputResponses":{}}),
        )
        .await?;
    expect(&input, 404, "task input without token")?;

    let find = stack
        .post(
            &local,
            "/api/mcp/scarlett/tasks/find",
            &json!({"taskId":"never-run"}),
        )
        .await?;
    expect(&find, 404, "task find without token")?;

    let invalid_find = stack
        .post(&local, "/api/mcp/scarlett/tasks/find", &json!({"taskId":""}))
        .await?;
    expect(&invalid_find, 400, "task find with empty id")?;

    let execute = stack
        .post(
            &local,
            "/api/mcp/scarlett/tools/list_agents/execute",
            &json!({"data":{}}),
        )
        .await?;
    expect(&execute, 404, "tool execute without token")?;

    let anonymous = stack.get(&Caller::Anonymous, "/api/mcp/builtin").await?;
    expect(&anonymous, 401, "anonymous builtin descriptor")?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn mcp_transport_serves_json_rpc_and_discovery_with_a_token() -> anyhow::Result<()> {
    let stack = enabled_stack().await?;
    let local = Caller::local();
    let authorization = bearer();
    let auth = [("authorization", authorization.as_str())];

    let discovery = stack.get(&local, "/.well-known/oauth-protected-resource/api/mcp").await?;
    expect(&discovery, 200, "oauth protected resource discovery")?;
    anyhow::ensure!(
        discovery.json["resource"]
            .as_str()
            .is_some_and(|resource| resource.ends_with("/api/mcp"))
            && discovery.json["bearer_methods_supported"] == json!(["header"]),
        "unexpected discovery body: {}",
        discovery.text
    );

    let challenge = stack.get(&local, "/api/mcp").await?;
    expect(&challenge, 401, "mcp root without bearer")?;
    anyhow::ensure!(
        challenge
            .headers
            .get("www-authenticate")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("resource_metadata=")),
        "missing bearer challenge: {:?}",
        challenge.headers
    );

    let not_post = stack
        .send(&local, "GET", "/api/mcp", None, "application/json", &auth)
        .await?;
    expect(&not_post, 405, "mcp root get with bearer")?;

    let initialize = json!({
        "jsonrpc":"2.0",
        "id":1,
        "method":"initialize",
        "params":{
            "protocolVersion":"2025-03-26",
            "capabilities":{},
            "clientInfo":{"name":"e2e","version":"1"}
        }
    });
    let initialized = stack
        .send(
            &local,
            "POST",
            "/api/mcp",
            Some(initialize.to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&initialized, 200, "mcp initialize")?;
    anyhow::ensure!(
        initialized.json["id"] == 1
            && initialized.json["result"]["serverInfo"]["name"] == "Scarlett"
            && initialized.json["result"]["capabilities"]["tools"].is_object(),
        "unexpected initialize reply: {}",
        initialized.text
    );

    let listed = stack
        .post(&local, "/api/mcp", &json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))
        .await?;
    expect(&listed, 401, "mcp tools/list without bearer")?;

    let tools = stack
        .send(
            &local,
            "POST",
            "/api/mcp",
            Some(
                json!({"jsonrpc":"2.0","id":2,"method":"tools/list"})
                    .to_string()
                    .into_bytes(),
            ),
            "application/json",
            &auth,
        )
        .await?;
    expect(&tools, 200, "mcp tools/list")?;
    anyhow::ensure!(
        tools.json["result"]["tools"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| entry["name"] == "list_agents")),
        "list_agents missing from tools/list: {}",
        &tools.text[..tools.text.len().min(400)]
    );

    let card = stack.get(&local, "/api/mcp/server-card").await?;
    expect(&card, 200, "server card")?;
    anyhow::ensure!(
        card.json["title"] == "Scarlett"
            && card.json["name"]
                .as_str()
                .is_some_and(|name| name.ends_with("/scarlett"))
            && card.json["remotes"][0]["type"] == "streamable-http"
            && card.json["remotes"][0]["url"]
                .as_str()
                .is_some_and(|url| url.ends_with("/api/mcp")),
        "unexpected server card: {}",
        card.text
    );
    anyhow::ensure!(
        card.headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            == Some("application/mcp-server-card+json"),
        "unexpected server card content type: {:?}",
        card.headers
    );

    let posted_card = stack
        .post(&local, "/api/mcp/server-card", &json!({}))
        .await?;
    expect(&posted_card, 405, "server card post")?;

    let descriptor = stack.get(&local, "/api/mcp/builtin").await?;
    expect(&descriptor, 200, "builtin descriptor")?;
    anyhow::ensure!(
        descriptor.json["enabled"] == true
            && descriptor.json["path"] == "/api/mcp"
            && descriptor.json["readOnly"] == false
            && descriptor.json["auth"] == json!({"type":"protected","provider":"operator"})
            && descriptor.json["toolsets"]
                .as_array()
                .is_some_and(|entries| entries.len() == 3),
        "unexpected builtin descriptor: {}",
        descriptor.text
    );

    let transport = stack
        .send(
            &local,
            "POST",
            "/api/mcp/scarlett/mcp",
            Some(initialize.to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&transport, 200, "server scoped mcp transport")?;
    anyhow::ensure!(
        transport.json["result"]["serverInfo"]["name"] == "Scarlett",
        "unexpected scoped transport reply: {}",
        transport.text
    );

    let get_sse = stack
        .send(&local, "GET", "/api/mcp/scarlett/sse", None, "application/json", &auth)
        .await?;
    expect(&get_sse, 404, "legacy sse get")?;
    anyhow::ensure!(
        get_sse.json["error"] == "Legacy SSE transport is unavailable for MCP v2 servers",
        "unexpected legacy sse get body: {}",
        get_sse.text
    );

    let post_sse = stack
        .send(&local, "POST", "/api/mcp/scarlett/sse", None, "application/json", &auth)
        .await?;
    expect(&post_sse, 404, "legacy sse post")?;
    anyhow::ensure!(
        post_sse.json["error"] == "Legacy SSE transport is unavailable for MCP v2 servers",
        "unexpected legacy sse post body: {}",
        post_sse.text
    );

    let messages = stack
        .send(
            &local,
            "POST",
            "/api/mcp/scarlett/messages",
            None,
            "application/json",
            &auth,
        )
        .await?;
    expect(&messages, 404, "legacy messages post")?;
    anyhow::ensure!(
        messages.json["error"] == "Legacy SSE transport is unavailable for MCP v2 servers",
        "unexpected legacy messages body: {}",
        messages.text
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn mcp_rest_reads_require_project_scope_and_return_catalogue_data() -> anyhow::Result<()> {
    let stack = enabled_stack().await?;
    let local = Caller::local();
    let project = stack.project("mcp-surface").await?;
    let scoped = Caller::project(project);
    let authorization = bearer();
    let auth = [("authorization", authorization.as_str())];

    let unscoped = stack
        .send(&local, "GET", "/api/mcp/v0/servers", None, "application/json", &auth)
        .await?;
    expect(&unscoped, 400, "server list without project")?;
    anyhow::ensure!(
        unscoped.json == json!({"error":"Select a project with X-Scarlett-Project.","code":"project_required"}),
        "unexpected unscoped server list: {}",
        unscoped.text
    );

    let servers = stack
        .send(&scoped, "GET", "/api/mcp/v0/servers", None, "application/json", &auth)
        .await?;
    expect(&servers, 200, "server list")?;
    anyhow::ensure!(
        servers.json["total_count"] == 1
            && servers.json["next"].is_null()
            && servers.json["servers"][0]["id"] == "scarlett"
            && servers.json["servers"][0]["name"] == "Scarlett"
            && servers.json["servers"][0]["transports"] == json!(["streamable-http"]),
        "unexpected server list: {}",
        servers.text
    );

    let detail = stack
        .send(
            &scoped,
            "GET",
            "/api/mcp/v0/servers/scarlett",
            None,
            "application/json",
            &auth,
        )
        .await?;
    expect(&detail, 200, "server detail")?;
    anyhow::ensure!(
        detail.json["id"] == "scarlett"
            && detail.json["version_detail"]["is_latest"] == true
            && detail.json["events_capability"] == true
            && detail.json["tasks_capability"] == true,
        "unexpected server detail: {}",
        detail.text
    );

    let wrong_version = stack
        .send(
            &scoped,
            "GET",
            "/api/mcp/v0/servers/scarlett?version=0.0.0-never",
            None,
            "application/json",
            &auth,
        )
        .await?;
    expect(&wrong_version, 404, "server detail with unknown version")?;

    let unknown_project = stack
        .send(
            &Caller::project(uuid::Uuid::new_v4()),
            "GET",
            "/api/mcp/v0/servers",
            None,
            "application/json",
            &auth,
        )
        .await?;
    expect(&unknown_project, 404, "server list for unknown project")?;
    anyhow::ensure!(
        unknown_project.json["code"] == "project_not_found",
        "unexpected unknown project body: {}",
        unknown_project.text
    );

    let tools = stack
        .send(&local, "GET", "/api/mcp/scarlett/tools", None, "application/json", &auth)
        .await?;
    expect(&tools, 200, "tool catalogue")?;
    anyhow::ensure!(
        tools.json["tools"]
            .as_array()
            .is_some_and(|entries| entries.iter().any(|entry| {
                entry["id"] == "list_agents" && entry["name"] == "list_agents"
            })),
        "list_agents missing from tool catalogue: {}",
        &tools.text[..tools.text.len().min(400)]
    );

    let tool = stack
        .send(
            &local,
            "GET",
            "/api/mcp/scarlett/tools/list_agents",
            None,
            "application/json",
            &auth,
        )
        .await?;
    expect(&tool, 200, "single tool")?;
    anyhow::ensure!(
        tool.json["id"] == "list_agents"
            && tool.json["inputSchema"]["type"] == "object"
            && tool.json["inputSchema"]["properties"]["query"].is_object(),
        "unexpected tool descriptor: {}",
        tool.text
    );

    let missing_tool = stack
        .send(
            &local,
            "GET",
            "/api/mcp/scarlett/tools/never-a-tool",
            None,
            "application/json",
            &auth,
        )
        .await?;
    expect(&missing_tool, 404, "unknown tool")?;
    anyhow::ensure!(
        missing_tool.json["error"]
            == "Tool with ID 'never-a-tool' not found on MCP server 'scarlett'",
        "unexpected unknown tool body: {}",
        missing_tool.text
    );

    let unscoped_events = stack
        .send(&local, "GET", "/api/mcp/scarlett/events", None, "application/json", &auth)
        .await?;
    expect(&unscoped_events, 400, "event catalogue without project")?;
    anyhow::ensure!(
        unscoped_events.json["code"] == "project_required",
        "unexpected unscoped event catalogue: {}",
        unscoped_events.text
    );

    let events = stack
        .send(&scoped, "GET", "/api/mcp/scarlett/events", None, "application/json", &auth)
        .await?;
    expect(&events, 200, "event catalogue")?;
    anyhow::ensure!(
        events.json["testEmit"] == false
            && events.json["events"]
                .as_array()
                .is_some_and(|entries| entries.iter().any(|entry| {
                    entry["name"] == "scarlett.run" && entry["emittable"] == false
                })),
        "unexpected event catalogue: {}",
        &events.text[..events.text.len().min(400)]
    );

    let resources = stack
        .send(&local, "GET", "/api/mcp/scarlett/resources", None, "application/json", &auth)
        .await?;
    expect(&resources, 400, "resources without project")?;

    let scoped_resources = stack
        .send(
            &scoped,
            "GET",
            "/api/mcp/scarlett/resources",
            None,
            "application/json",
            &auth,
        )
        .await?;
    expect(&scoped_resources, 200, "scoped resources")?;
    anyhow::ensure!(
        scoped_resources.json["resources"] == json!([]),
        "unexpected resources: {}",
        scoped_resources.text
    );

    let tasks = stack
        .send(&scoped, "GET", "/api/mcp/scarlett/tasks", None, "application/json", &auth)
        .await?;
    expect(&tasks, 200, "scoped tasks")?;
    anyhow::ensure!(
        tasks.json["tasks"] == json!([]) && tasks.json["surfaces"].is_array(),
        "unexpected tasks: {}",
        tasks.text
    );

    let bad_tasks = stack
        .send(
            &scoped,
            "GET",
            "/api/mcp/scarlett/tasks?status=not-a-status",
            None,
            "application/json",
            &auth,
        )
        .await?;
    expect(&bad_tasks, 400, "tasks with invalid status filter")?;
    anyhow::ensure!(
        bad_tasks.json["error"] == "Invalid query parameters"
            && bad_tasks.json["issues"][0]["field"] == "status",
        "unexpected task filter error: {}",
        bad_tasks.text
    );

    let find = stack
        .send(
            &scoped,
            "POST",
            "/api/mcp/scarlett/tasks/find",
            Some(json!({"taskId":"never-run"}).to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&find, 404, "find unknown task")?;

    let input = stack
        .send(
            &scoped,
            "POST",
            "/api/mcp/scarlett/tasks/never-run/input",
            Some(json!({"inputResponses":{}}).to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&input, 404, "input for unknown task")?;

    let cancel = stack
        .send(
            &scoped,
            "POST",
            "/api/mcp/scarlett/tasks/never-run/cancel",
            Some(json!({}).to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&cancel, 404, "cancel unknown task")?;

    let poll = stack
        .send(
            &scoped,
            "POST",
            "/api/mcp/scarlett/events/scarlett.run/poll",
            Some(
                json!({"arguments":{"factory_project_id":project.to_string()}})
                    .to_string()
                    .into_bytes(),
            ),
            "application/json",
            &auth,
        )
        .await?;
    expect(&poll, 200, "poll run events")?;
    anyhow::ensure!(
        poll.json["events"] == json!([]) && poll.json["cursor"].is_string(),
        "unexpected poll result: {}",
        poll.text
    );

    let invalid_poll = stack
        .send(
            &scoped,
            "POST",
            "/api/mcp/scarlett/events/scarlett.run/poll",
            Some(json!({"arguments":{"projectId":project.to_string()}}).to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&invalid_poll, 400, "poll with unrecognized event argument")?;
    anyhow::ensure!(
        invalid_poll.json["error"] == "Invalid event arguments",
        "unexpected invalid poll body: {}",
        invalid_poll.text
    );

    let unknown_event = stack
        .send(
            &scoped,
            "POST",
            "/api/mcp/scarlett/events/never.an.event/poll",
            Some(json!({"arguments":{}}).to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&unknown_event, 404, "poll unknown event")?;
    anyhow::ensure!(
        unknown_event.json["error"] == "Event not found",
        "unexpected unknown event body: {}",
        unknown_event.text
    );

    let forbidden_emit = stack
        .send(
            &scoped,
            "POST",
            "/api/mcp/scarlett/events/scarlett.run/emit",
            Some(json!({"data":{}}).to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&forbidden_emit, 404, "emit while test emit is disabled")?;
    anyhow::ensure!(
        forbidden_emit.json == json!({"error":"Not Found"}),
        "unexpected forbidden emit body: {}",
        forbidden_emit.text
    );

    let missing_uri = stack
        .send(
            &scoped,
            "POST",
            "/api/mcp/scarlett/resources/read",
            Some(json!({"uri":"artifact://never-there"}).to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&missing_uri, 404, "read missing artifact")?;

    let executed = stack
        .send(
            &scoped,
            "POST",
            "/api/mcp/scarlett/tools/list_agents/execute",
            Some(json!({"data":{}}).to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&executed, 200, "execute list_agents")?;
    anyhow::ensure!(
        executed.json["result"].is_object() && !executed.json["result"].is_null(),
        "unexpected list_agents execution: {}",
        &executed.text[..executed.text.len().min(400)]
    );

    let unknown_tool = stack
        .send(
            &local,
            "POST",
            "/api/mcp/scarlett/tools/never-a-tool/execute",
            Some(json!({"data":{}}).to_string().into_bytes()),
            "application/json",
            &auth,
        )
        .await?;
    expect(&unknown_tool, 500, "execute unknown tool")?;
    anyhow::ensure!(
        unknown_tool.json["error"] == "Unknown tool: never-a-tool",
        "unexpected unknown tool execution: {}",
        unknown_tool.text
    );
    Ok(())
}
