use super::*;
use axum::response::Response;

async fn send_map<S>(
    router: &S,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> TestResult<(StatusCode, Value)>
where
    S: tower::Service<Request<Body>, Response = Response<Body>> + Clone + Send + 'static,
    S::Future: Send,
    S::Error: std::fmt::Display + Send,
{
    let mut builder = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(method)
        .uri(path)
        .header(header::HOST, "localhost")
        .header(header::ORIGIN, "http://localhost")
        .header(super::super::observability_scope::PROJECT_HEADER, V1_PROJECT);
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            builder.body(Body::from(serde_json::to_vec(&value)?))
        }
        None => builder.body(Body::empty()),
    }?;
    let (parts, bytes) = timeout(Duration::from_secs(30), async {
        let (parts, body) = router
            .clone()
            .oneshot(body)
            .await
            .map_err(|error| error.to_string())?
            .into_parts();
        Ok::<_, Box<dyn std::error::Error>>((parts, to_bytes(body, 16 * 1024 * 1024).await?))
    })
    .await
    .map_err(|error| format!("{path}: request timed out: {error}"))??;
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).map_err(|error| format!("{path}: {error}"))?
    };
    Ok((parts.status, body))
}

#[path = "storedagenteditor.rs"]
mod editor_contracts;

#[tokio::test]
async fn mounted_stored_agent_export_is_deterministic_and_does_not_write_overrides() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let id = "mounted-export-agent";
    let create = json!({
        "id": id,
        "name": "Mounted export agent",
        "instructions": "Persisted instructions",
        "model": {"provider": "openai", "name": "gpt-4o-mini"},
        "autoPublish": false
    });
    let (status, created) = send(&router, Method::POST, "/api/stored/agents", Some(create)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], id);
    assert_eq!(created["instructions"], "Persisted instructions");

    let path = format!("/api/stored/agents/{id}/export");
    let changes = json!({"instructions":"Export-only instructions"});
    let (status, exported) = send(&router, Method::POST, &path, Some(changes.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{exported}");
    assert_eq!(exported["agentId"], id);
    assert_eq!(exported["fileName"], format!("agents/{id}.json"));
    assert_eq!(
        exported["config"],
        json!({
            "description":null,
            "instructions":"Export-only instructions",
            "model":{"name":"gpt-4o-mini","provider":"openai"},
            "name":"Mounted export agent"
        })
    );
    assert_eq!(
        exported["content"],
        "{\n  \"description\": null,\n  \"instructions\": \"Export-only instructions\",\n  \"model\": {\n    \"name\": \"gpt-4o-mini\",\n    \"provider\": \"openai\"\n  },\n  \"name\": \"Mounted export agent\"\n}\n"
    );

    let (status, repeated) = send(&router, Method::POST, &path, Some(changes)).await?;
    assert_eq!(status, StatusCode::OK, "{repeated}");
    assert_eq!(repeated, exported);
    let (status, stored) = send(
        &router,
        Method::GET,
        &format!("/api/stored/agents/{id}?status=draft"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{stored}");
    assert_eq!(stored["instructions"], "Persisted instructions");
    Ok(())
}

#[tokio::test]
async fn mounted_stored_agent_preview_change_request_and_favorites_are_available() -> TestResult {
    let fx = fixture().await?;
    let router = catalog_router(&fx);
    let id = "mounted-agent-extras";
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":id,
            "name":"Mounted agent extras",
            "instructions":"Persisted instructions",
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "autoPublish":true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");

    let (status, preview) = send(
        &router,
        Method::POST,
        "/api/stored/agents/preview-instructions",
        Some(json!({
            "blocks":[
                {"type":"text","content":"Hello {{name}}"},
                {"type":"prompt_block_ref","id":"welcome","rules":{"operator":"AND","conditions":[{"field":"name","operator":"equals","value":"Ada"}]}}
            ],
            "context":{"name":"Ada"}
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    assert_eq!(preview, json!({"result":"Hello Ada"}));

    let (status, malformed_preview) = send(
        &router,
        Method::POST,
        "/api/stored/agents/preview-instructions",
        Some(json!({"blocks":[{"type":"unknown","content":"ignored"}]})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed_preview}");
    assert_eq!(malformed_preview["issues"][0]["field"], "blocks.0.type");

    let (status, malformed_preview_rules) = send(
        &router,
        Method::POST,
        "/api/stored/agents/preview-instructions",
        Some(json!({
            "blocks":[{"type":"prompt_block_ref","id":"welcome","rules":{"operator":"AND","conditions":["invalid"]}}]
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{malformed_preview_rules}");
    assert_eq!(
        malformed_preview_rules["issues"][0]["field"],
        "blocks.0.rules"
    );

    let change_path = format!("/api/stored/agents/{id}/change-request");
    let (status, change_request) = send(
        &router,
        Method::POST,
        &change_path,
        Some(json!({"inspectOnly":true,"changeMessage":"Review mounted agent"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{change_request}");
    assert_eq!(
        change_request["error"],
        "Source control provider cannot open change requests"
    );
    let (status, invalid_change_request) = send(
        &router,
        Method::POST,
        &change_path,
        Some(json!({"inspectOnly":"true","changeMessage":"x".repeat(501)})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_change_request}");
    assert_eq!(invalid_change_request["issues"][0]["field"], "inspectOnly");
    assert!(
        invalid_change_request["issues"]
            .as_array()
            .is_some_and(|issues| issues.iter().any(|issue| issue["field"] == "changeMessage"))
    );

    let (status, unauthorized_favorite) = send(
        &router,
        Method::PUT,
        "/api/stored/agents/missing-agent/favorite",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        unauthorized_favorite["error"],
        "Stored agent with id missing-agent not found"
    );

    let favorite_path = format!("/api/stored/agents/{id}/favorite");
    let (status, favorited) = send(&router, Method::PUT, &favorite_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{favorited}");
    assert_eq!(favorited, json!({"favorited":true,"favoriteCount":1}));
    let (status, favorited_again) = send(&router, Method::PUT, &favorite_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{favorited_again}");
    assert_eq!(favorited_again, favorited);
    let (status, unfavorited) = send(&router, Method::DELETE, &favorite_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{unfavorited}");
    assert_eq!(unfavorited, json!({"favorited":false,"favoriteCount":0}));

    Ok(())
}

#[tokio::test]
async fn mounted_stored_agent_ids_with_encoded_separators_round_trip() -> TestResult {
    let fx = fixture().await?;
    let router = catalog_router(&fx).map_request(crate::units::route_on_hono_path);
    for (id, encoded) in [
        ("mounted-agent/encoded", "mounted-agent%2Fencoded"),
        ("mounted-agent%2Fliteral", "mounted-agent%252Fliteral"),
        ("mounted-agent 50%", "mounted-agent%2050%25"),
    ] {
        let (status, created) = send_map(
            &router,
            Method::POST,
            "/api/stored/agents",
            Some(json!({
                "id":id,
                "name":"Mounted encoded agent",
                "instructions":"Persisted instructions",
                "model":{"provider":"openai","name":"gpt-4o-mini"},
                "autoPublish":true
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{id}: {created}");
        assert_eq!(created["id"], id);

        let path = format!("/api/stored/agents/{encoded}");
        let (status, read) = send_map(&router, Method::GET, &path, None).await?;
        assert_eq!(status, StatusCode::OK, "{id}: {read}");
        assert_eq!(read["id"], id);

        let (status, missing) = send_map(
            &router,
            Method::GET,
            &format!("{path}/versions/not-a-version"),
            None,
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{id}: {missing}");
    }
    Ok(())
}
