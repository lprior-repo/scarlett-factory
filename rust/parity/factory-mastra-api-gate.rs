const EXPOSE_HEADERS: HeaderValue =
    HeaderValue::from_static("Content-Length,X-Requested-With,WWW-Authenticate");
const ALLOW_HEADERS: HeaderValue = HeaderValue::from_static(
    "Content-Type,Authorization,A2A-Version,x-mastra-client-type,x-mastra-dev-playground,Mcp-Protocol-Version,Mcp-Method,Mcp-Name",
);
        )
            Err(_) => {
                return (
                    StatusCode::PAYLOAD_TOO_LARGE,
                    axum::Json(json!({"error":"Request body too large"})),
                )
                    .into_response();
            }
        return next
            .run(Request::from_parts(parts, Body::from(bytes)))
            .await;
    if !matches!(
        method,
        &Method::POST | &Method::PUT | &Method::PATCH | &Method::DELETE
    ) {
    Some(if limited_observability_route {
        OBSERVABILITY_BODY_LIMIT
    } else {
        DEFAULT_BODY_LIMIT
    })
    response_headers.insert(
        header::ACCESS_CONTROL_EXPOSE_HEADERS,
        EXPOSE_HEADERS.clone(),
    );
            header::VARY,
        );
        response_headers.insert(
            header::ACCESS_CONTROL_MAX_AGE,
            HeaderValue::from_static("3600"),
        );