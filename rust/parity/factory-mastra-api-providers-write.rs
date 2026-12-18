use super::*;
pub(super) async fn handle_tool_provider(
    pool: &PgPool,
    request: Request,
    path: String,
    config: &ProviderRegistryConfig,
) -> Response {
    let route = path
        .strip_prefix("/api/tool-providers/")
        .and_then(|tail| tail.split_once('/'));
    let is_authorize =
        request.method() == Method::POST && route.is_some_and(|(_, route)| route == "authorize");
    let is_connection_status = request.method() == Method::POST
        && route.is_some_and(|(_, route)| route == "connection-status");
    let is_connection_update = request.method() == Method::PATCH
        && route.is_some_and(|(_, route)| {
            route
                .strip_prefix("connections/")
                .is_some_and(|connection_id| {
                    !connection_id.is_empty() && !connection_id.contains('/')
                })
        });
    if is_authorize || is_connection_status || is_connection_update {
        let auth = match resolve_request_auth(&request) {
            Ok(auth) => auth,
            Err(auth_error) => return request_auth_error(auth_error, request.headers()),
        };
        let (parts, body) = request.into_parts();
        let Ok(bytes) = to_bytes(body, 4_718_592).await else {
            return error(
                StatusCode::BAD_REQUEST,
                "Invalid request body",
                &parts.headers,
            );
        };
        let Ok(parsed) = serde_json::from_slice::<Value>(&bytes) else {
            return error(
                StatusCode::BAD_REQUEST,
                "Invalid request body",
                &parts.headers,
            );
        };
        let issues = provider_body_issues(&parsed, is_authorize, is_connection_status);
        if !issues.is_empty() {
            return validation_errors("request body", issues, &parts.headers);
        }
        let Some((provider_id, route)) = route else {
            return error(StatusCode::NOT_FOUND, "Not found", &parts.headers);
        };
        let id = crate::units::hono_decode_component(provider_id);
        match route {
            "authorize" => {
                return authorize::dispatch(pool, &auth, &id, &parsed, config, &parts.headers)
                    .await;
            }
            "connection-status" => {
                return connection_status::dispatch(
                    pool,
                    &auth,
                    &id,
                    &parsed,
                    config,
                    &parts.headers,
                )
                .await;
            }
            _ => {
                let Some((_, connection)) = connection_path_identity(&path) else {
                    return error(StatusCode::NOT_FOUND, "Not found", &parts.headers);
                };
                let connection = crate::units::hono_decode_component(connection);
                return update_connection::dispatch(
                    pool,
                    &auth,
                    &id,
                    &connection,
                    &parsed,
                    config,
                    &parts.headers,
                )
                .await;
            }
        }
    }
    let issues = tool_provider_query_issues(&request, &path);
    if !issues.is_empty() {
        return validation_errors("query parameters", issues, request.headers());
    }
    if request.method() == Method::DELETE {
        return delete_connection(pool, request, &path).await;
    }
    provider_read(pool, &path, request, config).await
}
