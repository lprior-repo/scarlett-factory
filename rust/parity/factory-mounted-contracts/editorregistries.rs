use super::*;

#[path = "registryimport.rs"]
mod registryimport;

#[tokio::test]
async fn editor_registry_catalog_and_required_input_validation_are_mounted() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, registries) =
        send(&router, Method::GET, "/api/editor/builder/registries", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        registries,
        json!({"registries": [{"id":"skills-sh", "enabled":false, "label":"skills.sh"}]})
    );

    let (status, missing_query) = send(
        &router,
        Method::GET,
        "/api/editor/builder/registries/skills-sh/search",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        missing_query,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"q", "message":"Invalid input: expected string, received undefined"}]
        })
    );

    let (status, missing_preview_fields) = send(
        &router,
        Method::GET,
        "/api/editor/builder/registries/skills-sh/preview",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        missing_preview_fields,
        json!({
            "error":"Invalid query parameters",
            "issues":[
                {"field":"owner", "message":"Invalid input: expected string, received undefined"},
                {"field":"repo", "message":"Invalid input: expected string, received undefined"},
                {"field":"path", "message":"Invalid input: expected string, received undefined"}
            ]
        })
    );

    let (status, missing_install_fields) = send(
        &router,
        Method::POST,
        "/api/editor/builder/registries/skills-sh/install",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        missing_install_fields,
        json!({
            "error":"Invalid request body",
            "issues":[
                {"field":"owner", "message":"Invalid input: expected string, received undefined"},
                {"field":"repo", "message":"Invalid input: expected string, received undefined"},
                {"field":"skillName", "message":"Invalid input: expected string, received undefined"}
            ]
        })
    );
    Ok(())
}

#[tokio::test]
async fn editor_registry_operations_validate_present_malformed_fields() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, search) = send(
        &router,
        Method::GET,
        "/api/editor/builder/registries/skills-sh/search?q=agent&limit=101",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        search,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"limit", "message":"Too big: expected number to be <=100"}]
        })
    );

    let (status, invalid_search) = send(
        &router,
        Method::GET,
        "/api/editor/builder/registries/skills-sh/search?q=agent&limit=not-a-number",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid_search,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"limit", "message":"Invalid input: expected number, received NaN"}]
        })
    );

    let (status, popular) = send(
        &router,
        Method::GET,
        "/api/editor/builder/registries/skills-sh/popular?limit=3&offset=5",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        popular,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"offset", "message":"offset must be a multiple of limit (the upstream registry pages by `limit`)"}]
        })
    );

    let (status, preview) = send(
        &router,
        Method::GET,
        "/api/editor/builder/registries/skills-sh/preview?owner=example&repo=skills&path=demo&path=other",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        preview,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"path", "message":"Invalid input: expected string, received array"}]
        })
    );

    let (status, install) = send(
        &router,
        Method::POST,
        "/api/editor/builder/registries/skills-sh/install",
        Some(json!({"owner": 42, "repo":"skills", "skillName":null, "visibility":"team"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        install,
        json!({
            "error":"Invalid request body",
            "issues":[
                {"field":"owner", "message":"Invalid input: expected string, received number"},
                {"field":"skillName", "message":"Invalid input: expected string, received null"},
                {"field":"visibility", "message":r#"Invalid option: expected one of "private"|"public""#}
            ]
        })
    );

    let (status, unknown_missing_query) = send(
        &router,
        Method::GET,
        "/api/editor/builder/registries/unregistered/search",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        unknown_missing_query,
        json!({
            "error":"Invalid query parameters",
            "issues":[{"field":"q", "message":"Invalid input: expected string, received undefined"}]
        })
    );

    let (status, invalid_root) = send(
        &router,
        Method::POST,
        "/api/editor/builder/registries/skills-sh/install",
        Some(json!(["not", "an object"])),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        invalid_root,
        json!({
            "error":"Invalid request body",
            "issues":[{"field":"root", "message":"Invalid input: expected object, received array"}]
        })
    );
    Ok(())
}

#[tokio::test]
async fn editor_registry_queries_gate_disabled_and_unknown_registries_before_upstream_work()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    for registry_id in ["skills-sh", "unregistered"] {
        let cases = [
            (
                Method::GET,
                format!("/api/editor/builder/registries/{registry_id}/search?q=agent&limit=5"),
                None,
            ),
            (
                Method::GET,
                format!("/api/editor/builder/registries/{registry_id}/popular?limit=5&offset=0"),
                None,
            ),
            (
                Method::GET,
                format!(
                    "/api/editor/builder/registries/{registry_id}/preview?owner=example&repo=skills&path=demo"
                ),
                None,
            ),
            (
                Method::POST,
                format!("/api/editor/builder/registries/{registry_id}/install"),
                Some(json!({"owner":"example", "repo":"skills", "skillName":"demo"})),
            ),
        ];
        for (method, path, body) in cases {
            let (status, response) = send(&router, method, &path, body).await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{path}: {response}");
            assert_eq!(response, json!({"error":"Registry not found"}), "{path}");
        }
    }
    Ok(())
}
