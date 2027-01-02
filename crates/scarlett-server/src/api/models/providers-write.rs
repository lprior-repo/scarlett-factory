use super::*;
use super::adapter::{Context, Failure, Operation};

pub(super) async fn handle_tool_provider(pool: &PgPool, request: Request, path: String, config: &ProviderRegistryConfig) -> Response {
    let headers = request.headers();
    let auth = match project_auth(&request) {
        Ok(auth) => auth,
        Err(response) => return response,
    };
    if path == "/api/tool-providers" {
        let (parts, _) = request.into_parts();
        return list(pool, &auth, &parts, config).await;
    }
    let Some((raw_id, route)) = path.strip_prefix("/api/tool-providers/").and_then(|tail| tail.split_once('/')) else {
        return not_found(&request);
    };
    let id = crate::units::hono_decode_component(raw_id);
    if request.method() == Method::POST || request.method() == Method::PATCH {
        return write(pool, &auth, request, &id, route, config).await;
    }
    let issues = tool_provider_query_issues(&request, &path);
    if !issues.is_empty() {
        return validation_errors("query parameters", issues, headers);
    }
    if request.method() == Method::DELETE {
        let Some((_, connection)) = connection_path_identity(&path) else {
            return not_found(&request);
        };
        let connection = crate::units::hono_decode_component(connection);
        return revoke::dispatch(pool, request, config, &id, &connection).await;
    }
    let query = if route == "tools" {
        match query::parse_tools_query(&request) {
            Ok(query) => Some(query),
            Err(issues) => return validation_errors("query parameters", issues, headers),
        }
    } else { None };
    let metadata = match configured_tool_provider(config, &id, headers).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let toolkit = query_value(&request, "toolkit");
    if let Some(connection) = route.strip_prefix("connections/").and_then(|tail| tail.strip_suffix("/usage")) {
        let connection = crate::units::hono_decode_component(connection);
        return usage::read(pool, &id, &connection, &auth.user_id, &auth.org_id, auth.project_id, toolkit.as_deref(), headers).await;
    }
    let client = match adapter::resolve(config, &id) {
        Ok(client) => client,
        Err(reason) => return adapter::respond(Err(reason), headers),
    };
    let slug = route.strip_prefix("tools/").and_then(|tail| tail.strip_suffix("/schema"))
        .or_else(|| route.strip_prefix("auth-status/")).map(crate::units::hono_decode_component);
    let operation = match read_operation(route, toolkit.as_deref(), slug.as_deref(), &request) {
        Ok(operation) => operation,
        Err(reason) => return adapter::respond(Err(reason), headers),
    };
    let (parts, _) = request.into_parts();
    let context = adapter::context(pool, &auth, &metadata, &parts);
    let result = adapter::bounded(client.request(context, operation)).await.map(|value| {
        match query {
            Some(query) => query::catalog_tools(value, &query),
            None => value,
        }
    });
    adapter::respond(result, &parts.headers)
}

async fn list(pool: &PgPool, auth: &RequestAuth, request: &axum::http::request::Parts, config: &ProviderRegistryConfig) -> Response {
    let headers = &request.headers;
    let mut registry = match configured_registry(config).await {
        Ok(Some(registry)) => registry,
        Ok(None) => json!({"toolProviders":{}}),
        Err(_) => return error(StatusCode::INTERNAL_SERVER_ERROR, "Invalid provider registry", headers),
    };
    let Some(providers) = registry["toolProviders"].as_object_mut() else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "Invalid provider registry", headers);
    };
    for id in ["composio", "mcp"] {
        if providers.get(id).is_some_and(|p| p["enabled"].as_bool() == Some(false)) { continue; }
        let Some(default) = default_tool_provider(id, config) else { continue; };
        let metadata = providers.get(id).map_or(&default, |value| value);
        let context = adapter::context(pool, auth, metadata, request);
        let Ok(client) = adapter::resolve(config, id) else { continue; };
        let health = adapter::bounded(client.request(context, Operation::Health)).await;
        if !providers.contains_key(id) && !health.is_ok_and(|value| value["ok"].as_bool() == Some(true)) { continue; }
        let provider = providers.entry(id).or_insert(default);
        provider["capabilities"]["supportsRevoke"] = json!(client.supports_revoke());
        provider["capabilities"]["batchConnectionStatus"] = json!(true);
        provider["capabilities"]["reauthorizeReusesConnectionId"] = json!(true);
        provider["capabilities"]["multipleConnectionsPerToolkit"] = json!(true);
    }
    match catalog_wire::providers(&registry) {
        Ok(body) => native_json(StatusCode::OK, body, headers),
        Err(()) => error(StatusCode::INTERNAL_SERVER_ERROR, "Invalid provider registry", headers),
    }
}

fn read_operation<'a>(route: &str, toolkit: Option<&'a str>, slug: Option<&'a str>, request: &Request) -> adapter::Result<Operation<'a>> {
    Ok(match route {
        "toolkits" => Operation::Toolkits,
        "tools" => Operation::Tools(toolkit),
        "connections" => Operation::Connections(query::ConnectionQuery::parse(request)),
        "connection-fields" => Operation::Fields(toolkit.ok_or(Failure::Invalid("Toolkit required"))?),
        "health" => Operation::Health,
        _ if route.starts_with("auth-status/") => Operation::AuthStatus(slug.ok_or(Failure::Missing)?),
        _ => Operation::Schema(slug.ok_or(Failure::Missing)?),
    })
}

async fn write(pool: &PgPool, auth: &RequestAuth, request: Request, id: &str, route: &str, config: &ProviderRegistryConfig) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let Ok(body) = parse_provider_body(body).await else {
        return error(StatusCode::BAD_REQUEST, "Invalid request body", headers);
    };
    let execution = route.strip_prefix("tools/").and_then(|tail| tail.strip_suffix("/execute"));
    if execution.is_none() {
        let issues = provider_body_issues(&body, route == "authorize", route == "connection-status");
        if !issues.is_empty() { return validation_errors("request body", issues, headers); }
    }
    if let Some(connection) = route.strip_prefix("connections/") {
        let connection = crate::units::hono_decode_component(connection);
        return update_connection::dispatch(pool, auth, id, &connection, &body, config, headers).await;
    }
    let metadata = match configured_tool_provider(config, id, headers).await {
        Ok(metadata) => metadata,
        Err(response) => return response,
    };
    let client = match adapter::resolve(config, id) {
        Ok(client) => client,
        Err(reason) => return adapter::respond(Err(reason), headers),
    };
    if let Some(slug) = execution {
        let Some(client) = config.composio.as_ref().filter(|_| id == "composio") else {
            return adapter::respond(Err(Failure::Unavailable), headers);
        };
        return adapter::respond(adapter::bounded(client.execute_tool(pool, auth, slug, &body)).await, headers);
    }
    let context = Context { pool, auth, metadata: &metadata, headers, extensions: &parts.extensions };
    let result = if route == "authorize" {
        adapter::bounded(client.request(context, Operation::Authorize(&body))).await
    } else {
        match adapter::checked_items(&body) {
            Ok((ids, toolkits)) => adapter::bounded(client.request(context, Operation::Status(&ids, &toolkits))).await,
            Err(reason) => Err(reason),
        }
    };
    adapter::respond(result, headers)
}
