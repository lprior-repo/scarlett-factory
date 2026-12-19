use super::*;
use axum::body::{Body, to_bytes};
use axum::http::{Request, header};
use tower::ServiceExt;

#[tokio::test]
async fn api_root_uses_public_host_and_openapi_advertises_operations() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, headers, body) = raw(&router, Method::GET, "/api", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/html; charset=UTF-8")
    );
    let html = std::str::from_utf8(&body)?;
    assert!(html.contains("http://localhost/swagger-ui"), "{html}");

    let request = Request::builder()
        .method(Method::GET)
        .uri("/api")
        .header(header::HOST, "Alias.Example.Invalid:8080")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 65_536).await?;
    let html = std::str::from_utf8(&body)?;
    assert!(
        html.contains("http://alias.example.invalid:8080/swagger-ui"),
        "{html}"
    );
    assert!(!html.contains("${baseUrl}"), "{html}");

    let (status, headers, body) = raw(&router, Method::GET, "/api/openapi.json", None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/json")
    );
    let document: Value = serde_json::from_slice(&body)?;
    assert_eq!(document["openapi"], "3.1.0");
    assert_eq!(document["info"]["title"], "Mastra API");
    assert_eq!(document["servers"][0]["url"], "/api");

    let agent = &document["paths"]["/agents"]["get"];
    assert_eq!(agent["summary"], "List all agents");
    assert_eq!(
        agent["responses"]["200"]["content"]["application/json"]["schema"]["type"],
        "object"
    );
    assert_eq!(
        agent["responses"]["200"]["content"]["application/json"]["schema"]["propertyNames"]["type"],
        "string"
    );
    assert_eq!(
        agent["responses"]["200"]["content"]["application/json"]["schema"]["additionalProperties"]
            ["required"][0],
        "name"
    );
    assert!(agent["parameters"].as_array().is_some_and(|parameters| {
        parameters.iter().any(|parameter| {
            parameter["name"] == "partial"
                && parameter["in"] == "query"
                && parameter["required"] == false
                && parameter["schema"]["type"] == "string"
        })
    }));

    let workflow = &document["paths"]["/workflows"]["get"];
    assert_eq!(workflow["summary"], "List all workflows");
    let workflow_schema = &workflow["responses"]["200"]["content"]["application/json"]["schema"];
    assert_eq!(workflow_schema["type"], "object");
    assert_eq!(
        workflow_schema["additionalProperties"]["required"][0],
        "steps"
    );
    assert_eq!(
        workflow_schema["additionalProperties"]["required"][1],
        "allSteps"
    );
    assert_eq!(
        workflow_schema["additionalProperties"]["required"][2],
        "stepGraph"
    );

    let api_schema_operation = &document["paths"]["/system/api-schema"]["get"];
    assert_eq!(api_schema_operation["summary"], "Get API schema manifest");
    let api_schema_response =
        &api_schema_operation["responses"]["200"]["content"]["application/json"]["schema"];
    assert_eq!(api_schema_response["required"][0], "version");
    assert_eq!(api_schema_response["required"][1], "routes");

    let packages_operation = &document["paths"]["/system/packages"]["get"];
    assert_eq!(
        packages_operation["summary"],
        "Get installed Mastra packages and Studio capabilities"
    );
    let packages_response =
        &packages_operation["responses"]["200"]["content"]["application/json"]["schema"];
    assert!(
        packages_response["required"]
            .as_array()
            .is_some_and(|required| {
                [
                    "packages",
                    "isDev",
                    "cmsEnabled",
                    "liveKitConnectionRouteEnabled",
                    "observabilityEnabled",
                ]
                .iter()
                .all(|field| required.iter().any(|item| item == field))
            })
    );
    assert_eq!(
        packages_response["properties"]["packages"]["items"]["required"][0],
        "name"
    );
    assert_eq!(
        packages_response["properties"]["packages"]["items"]["required"][1],
        "version"
    );
    Ok(())
}

#[tokio::test]
async fn system_discovery_endpoints_return_their_declared_contracts() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, schema) = send(&router, Method::GET, "/api/system/api-schema", None).await?;
    assert_eq!(status, StatusCode::OK, "{schema}");
    assert_eq!(schema["version"], 1);
    let routes = schema["routes"]
        .as_array()
        .ok_or("API schema routes must be an array")?;

    let agent = routes
        .iter()
        .find(|route| route["method"] == "GET" && route["path"] == "/agents")
        .ok_or("API schema must advertise GET /agents")?;
    assert_eq!(agent["responseType"], "json");
    assert_eq!(agent["responseShape"]["kind"], "record");
    assert_eq!(
        agent["queryParamSchema"]["properties"]["partial"]["type"],
        "string"
    );
    assert_eq!(agent["responseSchema"]["type"], "object");
    assert_eq!(agent["responseSchema"]["propertyNames"]["type"], "string");
    assert_eq!(
        agent["responseSchema"]["additionalProperties"]["required"][0],
        "name"
    );

    let workflow = routes
        .iter()
        .find(|route| route["method"] == "GET" && route["path"] == "/workflows")
        .ok_or("API schema must advertise GET /workflows")?;
    assert_eq!(workflow["responseShape"]["kind"], "record");
    assert_eq!(
        workflow["responseSchema"]["additionalProperties"]["required"][0],
        "steps"
    );
    assert_eq!(
        workflow["responseSchema"]["additionalProperties"]["required"][1],
        "allSteps"
    );
    assert_eq!(
        workflow["responseSchema"]["additionalProperties"]["required"][2],
        "stepGraph"
    );

    let api_schema_route = routes
        .iter()
        .find(|route| route["method"] == "GET" && route["path"] == "/system/api-schema")
        .ok_or("API schema must advertise GET /system/api-schema")?;
    assert_eq!(api_schema_route["responseShape"]["kind"], "object-property");
    assert_eq!(api_schema_route["responseShape"]["listProperty"], "routes");

    let packages_route = routes
        .iter()
        .find(|route| route["method"] == "GET" && route["path"] == "/system/packages")
        .ok_or("API schema must advertise GET /system/packages")?;
    assert_eq!(packages_route["responseShape"]["kind"], "single");
    assert_eq!(
        packages_route["responseSchema"]["properties"]["packages"]["items"]["required"][0],
        "name"
    );
    assert_eq!(
        packages_route["responseSchema"]["properties"]["packages"]["items"]["required"][1],
        "version"
    );
    assert!(
        packages_route["responseSchema"]["required"]
            .as_array()
            .is_some_and(|required| {
                [
                    "packages",
                    "isDev",
                    "cmsEnabled",
                    "liveKitConnectionRouteEnabled",
                    "observabilityEnabled",
                ]
                .iter()
                .all(|field| required.iter().any(|item| item == field))
            })
    );

    let (status, packages) = send(&router, Method::GET, "/api/system/packages", None).await?;
    assert_eq!(status, StatusCode::OK, "{packages}");
    assert_eq!(packages["storageType"], "MastraCompositeStore");
    assert!(packages["packages"].as_array().is_some_and(|entries| {
        entries.iter().any(|entry| {
            entry["name"] == "@mastra/core"
                && entry["version"]
                    .as_str()
                    .is_some_and(|version| !version.is_empty())
        })
    }));
    for field in [
        "isDev",
        "cmsEnabled",
        "observabilityEnabled",
        "liveKitConnectionRouteEnabled",
    ] {
        assert!(packages[field].is_boolean(), "{field}: {packages}");
    }
    Ok(())
}
