use super::*;
use crate::units::factory_scarlett_api_workspaces::SkillsRegistry;
use axum::{Json, http::Uri, routing::get};
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn mounted_skill_catalog_rejects_invalid_paging_before_upstream_fetch() -> TestResult {
    let fx = fixture().await?;
    let upstream_requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = upstream_requests.clone();
    let service = Router::new().fallback(get(move |uri: Uri| {
        let log = log.clone();
        async move {
            log.lock().unwrap().push(uri.to_string());
            (StatusCode::OK, Json(json!({"total":1,"skills":[]})))
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let router = router_for(&fx)
        .await?
        .layer(axum::Extension(SkillsRegistry(base)));

    for (path, expected_issue) in [
        (
            "/api/workspaces/workspace-fixture/skills-sh/search?q=zirconium&limit=0",
            json!({"field":"limit","message":"Too small: expected number to be >=1"}),
        ),
        (
            "/api/workspaces/workspace-fixture/skills-sh/search?q=zirconium&limit=Infinity",
            json!({"field":"limit","message":"Invalid input: expected number, received Infinity"}),
        ),
        (
            "/api/workspaces/workspace-fixture/skills-sh/popular?limit=0&offset=0",
            json!({"field":"limit","message":"Too small: expected number to be >=1"}),
        ),
        (
            "/api/workspaces/workspace-fixture/skills-sh/popular?limit=1.5&offset=0",
            json!({"field":"limit","message":"Invalid input: expected int, received number"}),
        ),
        (
            "/api/workspaces/workspace-fixture/skills-sh/search?q=zirconium&limit=101",
            json!({"field":"limit","message":"Too big: expected number to be <=100"}),
        ),
        (
            "/api/workspaces/workspace-fixture/skills-sh/popular?limit=101&offset=0",
            json!({"field":"limit","message":"Too big: expected number to be <=100"}),
        ),
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert_eq!(body["issues"][0], expected_issue, "{path}");
        assert!(
            upstream_requests.lock().unwrap().is_empty(),
            "{path} reached upstream"
        );
    }

    // The registry pages by `limit`; an offset between page boundaries stays valid and is
    // served from the page that contains it.
    for (path, expected, upstream) in [
        (
            "/api/workspaces/workspace-fixture/skills-sh/popular?limit=1&offset=0",
            json!({"count":1,"limit":1,"offset":0,"skills":[]}),
            "/api/skills/top?pageSize=1&page=1",
        ),
        (
            "/api/workspaces/workspace-fixture/skills-sh/popular?limit=3&offset=5",
            json!({"count":1,"limit":3,"offset":5,"skills":[]}),
            "/api/skills/top?pageSize=3&page=2",
        ),
    ] {
        let (status, body) = send(&router, Method::GET, path, None).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert_eq!(body, expected, "{path}");
        assert_eq!(
            upstream_requests.lock().unwrap().last().map(String::as_str),
            Some(upstream),
            "{path}"
        );
    }
    assert_eq!(upstream_requests.lock().unwrap().len(), 2);
    server.abort();
    Ok(())
}

/// The `limit`/`offset` schemas the OpenAPI document and the API schema manifest each publish
/// for a workspace skills.sh read.
fn published_query_schemas(
    openapi: &Value,
    manifest: &Value,
    leaf: &str,
    name: &str,
) -> TestResult<(Value, Value)> {
    let operation = format!("/workspaces/{{workspaceId}}/skills-sh/{leaf}");
    let from_openapi = openapi["paths"][operation.as_str()]["get"]["parameters"]
        .as_array()
        .and_then(|parameters| {
            parameters
                .iter()
                .find(|parameter| parameter["name"] == name)
        })
        .map(|parameter| parameter["schema"].clone())
        .ok_or_else(|| format!("OpenAPI declares no {name} parameter for skills-sh/{leaf}"))?;
    let route = format!("/workspaces/:workspaceId/skills-sh/{leaf}");
    let from_manifest = manifest["routes"]
        .as_array()
        .and_then(|routes| {
            routes.iter().find(|candidate| {
                candidate["method"] == "GET" && candidate["path"] == route.as_str()
            })
        })
        .and_then(|declared| declared["queryParamSchema"]["properties"].get(name))
        .cloned()
        .ok_or_else(|| format!("API schema declares no {name} parameter for skills-sh/{leaf}"))?;
    Ok((from_openapi, from_manifest))
}

#[test]
fn published_workspace_skills_sh_paging_schema_is_the_enforced_contract() -> TestResult {
    let openapi: Value = serde_json::from_slice(include_bytes!(
        "../../../assets/factory-openapi-original.json"
    ))?;
    let manifest: Value = serde_json::from_slice(include_bytes!(
        "../../../assets/factory-scarlett-api-schema.json"
    ))?;

    // `limit` is the registry page size: an integer in 1..=100, rejected outside that range by
    // `mounted_skill_catalog_rejects_invalid_paging_before_upstream_fetch`.
    for leaf in ["search", "popular"] {
        let (from_openapi, from_manifest) =
            published_query_schemas(&openapi, &manifest, leaf, "limit")?;
        assert_eq!(from_openapi, from_manifest, "{leaf}: documents disagree");
        assert_eq!(from_openapi["type"], "integer", "{leaf}");
        assert_eq!(from_openapi["default"], 10, "{leaf}");
        assert_eq!(from_openapi["minimum"], 1, "{leaf}");
        assert_eq!(from_openapi["maximum"], 100, "{leaf}");
    }

    // `offset` is any finite number: the route serves an offset between page boundaries.
    let (from_openapi, from_manifest) =
        published_query_schemas(&openapi, &manifest, "popular", "offset")?;
    assert_eq!(
        from_openapi, from_manifest,
        "popular offset: documents disagree"
    );
    assert_eq!(from_openapi["type"], "number");
    for rule in [
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
    ] {
        assert!(
            from_openapi.get(rule).is_none(),
            "popular offset declares {rule}: {from_openapi}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn mounted_skills_sh_reads_validate_queries_before_upstream_access() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, search_missing_query) = send(
        &router,
        Method::GET,
        "/api/workspaces/workspace-fixture/skills-sh/search",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{search_missing_query}");
    assert_eq!(search_missing_query["issues"][0]["field"], "q");
    assert_eq!(
        search_missing_query["issues"][0]["message"],
        "Invalid input: expected string, received undefined"
    );

    let (status, search_invalid_limit) = send(
        &router,
        Method::GET,
        "/api/workspaces/workspace-fixture/skills-sh/search?q=zirconium&limit=NaN",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{search_invalid_limit}");
    assert_eq!(search_invalid_limit["issues"][0]["field"], "limit");
    assert_eq!(
        search_invalid_limit["issues"][0]["message"],
        "Invalid input: expected number, received NaN"
    );

    let (status, popular_invalid_pagination) = send(
        &router,
        Method::GET,
        "/api/workspaces/workspace-fixture/skills-sh/popular?limit=invalid&offset=NaN",
        None,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "{popular_invalid_pagination}"
    );
    assert_eq!(
        popular_invalid_pagination["issues"],
        json!([
            {"field": "limit", "message": "Invalid input: expected number, received NaN"},
            {"field": "offset", "message": "Invalid input: expected number, received NaN"}
        ])
    );

    let (status, preview_missing_parameters) = send(
        &router,
        Method::GET,
        "/api/workspaces/workspace-fixture/skills-sh/preview",
        None,
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "{preview_missing_parameters}"
    );
    assert_eq!(
        preview_missing_parameters["issues"]
            .as_array()
            .map(|issues| issues
                .iter()
                .map(|issue| issue["field"].as_str().unwrap())
                .collect::<Vec<_>>()),
        Some(vec!["owner", "repo", "path"])
    );
    Ok(())
}

#[tokio::test]
async fn mounted_skills_sh_mutations_validate_payloads_and_reach_workspace_lookup() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, invalid_install) = send(
        &router,
        Method::POST,
        "/api/workspaces/workspace-fixture/skills-sh/install",
        Some(json!({"owner": "example", "repo": 7, "skillName": "demo"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_install}");
    assert_eq!(invalid_install["issues"][0]["field"], "repo");
    assert_eq!(
        invalid_install["issues"][0]["message"],
        "Invalid input: expected string, received number"
    );

    let (status, install_missing_workspace) = send(
        &router,
        Method::POST,
        "/api/workspaces/workspace-fixture/skills-sh/install",
        Some(json!({"owner": "example", "repo": "skills", "skillName": "demo"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{install_missing_workspace}");
    assert_eq!(install_missing_workspace["error"], "Workspace not found");

    let (status, invalid_remove) = send(
        &router,
        Method::POST,
        "/api/workspaces/workspace-fixture/skills-sh/remove",
        Some(json!({"skillName": null})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_remove}");
    assert_eq!(invalid_remove["issues"][0]["field"], "skillName");
    assert_eq!(
        invalid_remove["issues"][0]["message"],
        "Invalid input: expected string, received null"
    );

    let (status, remove_missing_workspace) = send(
        &router,
        Method::POST,
        "/api/workspaces/workspace-fixture/skills-sh/remove",
        Some(json!({"skillName": "demo"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{remove_missing_workspace}");
    assert_eq!(remove_missing_workspace["error"], "Workspace not found");

    let (status, invalid_update) = send(
        &router,
        Method::POST,
        "/api/workspaces/workspace-fixture/skills-sh/update",
        Some(json!({"skillName": 12})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_update}");
    assert_eq!(invalid_update["issues"][0]["field"], "skillName");
    assert_eq!(
        invalid_update["issues"][0]["message"],
        "Invalid input: expected string, received number"
    );

    let (status, update_missing_workspace) = send(
        &router,
        Method::POST,
        "/api/workspaces/workspace-fixture/skills-sh/update",
        Some(json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{update_missing_workspace}");
    assert_eq!(update_missing_workspace["error"], "Workspace not found");
    Ok(())
}
