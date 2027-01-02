use super::*;

#[tokio::test]
async fn openapi_document_and_swagger_ui_are_served_by_the_production_router() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, headers, body) = raw(&router, Method::GET, "/api/openapi.json", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    let document: Value = serde_json::from_slice(&body)?;
    assert_eq!(document["openapi"], "3.1.0");
    assert_eq!(document["info"]["title"], "Scarlett Factory API");
    assert_eq!(document["servers"][0]["url"], "/api");
    assert_eq!(
        document["paths"].as_object().map(serde_json::Map::len),
        Some(309)
    );
    assert_eq!(
        document["paths"]["/agents"]["get"]["summary"],
        "List all agents"
    );
    assert!(document["paths"]["/web/factory/projects/{id}/goals"]["get"].is_object());
    assert!(document["paths"]["/web/factory/projects/{id}/goals/assessments"]["post"].is_object());

    let (status, headers, body) = raw(&router, Method::GET, "/swagger-ui", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/html; charset=UTF-8")
    );
    let html = std::str::from_utf8(&body)?;
    assert!(html.contains("<h2>Agents</h2>"), "{html}");
    assert!(html.contains("List all agents"), "{html}");
    assert!(html.contains("href=\"/api/openapi.json\""), "{html}");
    assert!(html.contains("<h2>Storage compatibility</h2>"), "{html}");
    assert!(html.contains("<h2>Graph retrieval</h2>"), "{html}");
    for term in ["linkedChunkIds", "maxNeighbors", "graphDepth", "seedId", "rerankScore", "smoothStream"] {
        assert!(html.contains(term), "missing {term} from API reference");
    }
    assert!(
        html.contains("Conversation memory</th><td>PostgreSQL</td><td>Required"),
        "{html}"
    );
    assert!(
        html.contains("Vector indexes</th><td>PostgreSQL with pgvector</td><td>Optional"),
        "{html}"
    );
    assert!(
        html.contains("SQLite and Turso are not supported server storage backends"),
        "{html}"
    );
    assert!(!html.to_ascii_lowercase().contains("<script"), "{html}");
    Ok(())
}
