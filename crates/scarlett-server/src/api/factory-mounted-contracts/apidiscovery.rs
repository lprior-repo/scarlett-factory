use super::*;
use axum::body::{Body, to_bytes};
use axum::http::{Request, header};
use tower::ServiceExt;

#[tokio::test]
async fn api_root_ignores_the_host_header_and_openapi_advertises_operations() -> TestResult {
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
    assert!(html.contains("href=\"/swagger-ui\""), "{html}");

    let request = Request::builder()
        .method(Method::GET)
        .uri("/api")
        .header(header::HOST, "Alias.Example.Invalid:8080")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = to_bytes(response.into_body(), 65_536).await?;
    let html = std::str::from_utf8(&body)?;
    assert!(html.contains("href=\"/swagger-ui\""), "{html}");
    assert!(
        !html.to_ascii_lowercase().contains("alias.example.invalid"),
        "{html}"
    );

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
    assert_eq!(document["info"]["title"], "Scarlett Factory API");
    assert_eq!(document["servers"][0]["url"], "/api");

    let observe = &document["paths"]["/agents/{agentId}/observe"]["post"];
    assert_eq!(
        observe["responses"]["200"]["content"]["text/event-stream"]["schema"]["type"],
        "string"
    );
    for status in ["400", "401", "404", "409", "413", "500"] {
        assert!(
            observe["responses"][status].is_object(),
            "observe must document HTTP {status}"
        );
    }
    let offset =
        &observe["requestBody"]["content"]["application/json"]["schema"]["properties"]["offset"];
    assert_eq!(offset["type"], "integer");
    assert_eq!(offset["minimum"], 0);
    assert_eq!(offset["maximum"], i32::MAX);

    let recover = &document["paths"]["/agents/{agentId}/recover"]["post"];
    assert_eq!(
        recover["responses"]["200"]["content"]["text/event-stream"]["schema"]["type"],
        "string"
    );
    for status in ["400", "401", "404", "413", "500"] {
        assert!(
            recover["responses"][status].is_object(),
            "recover must document HTTP {status}"
        );
    }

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
        "Get native runtime and package metadata"
    );
    let packages_response =
        &packages_operation["responses"]["200"]["content"]["application/json"]["schema"];
    assert_eq!(
        packages_response["required"],
        json!([
            "runtime",
            "packages",
            "storageType",
            "isDev",
            "cmsEnabled",
            "liveKitConnectionRouteEnabled",
            "observabilityEnabled"
        ])
    );
    for field in [
        "isDev",
        "cmsEnabled",
        "liveKitConnectionRouteEnabled",
        "observabilityEnabled",
    ] {
        assert_eq!(packages_response["properties"][field]["type"], "boolean");
    }
    assert_eq!(
        packages_response["properties"]["runtime"]["required"],
        json!(["name", "language", "version"])
    );
    assert_eq!(
        packages_response["properties"]["runtime"]["properties"]["language"]["const"],
        "Rust"
    );
    assert_eq!(
        packages_response["properties"]["packages"]["items"]["required"],
        json!(["name", "version"])
    );
    assert_eq!(
        packages_response["properties"]["storageType"]["const"],
        "PostgreSQL"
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
    let openapi: Value = serde_json::from_slice(include_bytes!(concat!(
        env!("OUT_DIR"),
        "/factory-openapi.json"
    )))?;
    assert_eq!(openapi["info"]["title"], "Scarlett Factory API");
    assert_eq!(openapi["servers"][0]["url"], "/api");
    assert_eq!(
        openapi["paths"].as_object().map(serde_json::Map::len),
        Some(307)
    );
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, schema) = send(&router, Method::GET, "/api/system/api-schema", None).await?;
    assert_eq!(status, StatusCode::OK, "{schema}");
    assert_eq!(schema["version"], 1);
    let routes = schema["routes"]
        .as_array()
        .ok_or("API schema routes must be an array")?;
    for route in routes {
        assert!(route["method"].is_string(), "{route}");
        assert!(route["path"].is_string(), "{route}");
        assert_eq!(route["responseType"], json!("json"), "{route}");
        assert!(
            ["single", "array", "record", "object-property", "unknown"]
                .contains(&route["responseShape"]["kind"].as_str().unwrap_or_default()),
            "{route}"
        );
        if let Some(pagination) = route["responseShape"]["paginationProperty"].as_str() {
            assert!(["page", "pagination"].contains(&pagination), "{route}");
        }
    }
    for path in [
        "/auth/sso/login",
        "/auth/sso/callback",
        "/auth/logout",
        "/auth/refresh",
        "/auth/credentials/sign-in",
        "/auth/credentials/sign-up",
    ] {
        assert!(
            !routes.iter().any(|route| route["path"] == json!(path)),
            "datastream route {path} must be absent"
        );
    }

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
        packages_route["responseSchema"]["required"],
        json!([
            "runtime",
            "packages",
            "storageType",
            "isDev",
            "cmsEnabled",
            "liveKitConnectionRouteEnabled",
            "observabilityEnabled"
        ])
    );
    for field in [
        "isDev",
        "cmsEnabled",
        "liveKitConnectionRouteEnabled",
        "observabilityEnabled",
    ] {
        assert_eq!(
            packages_route["responseSchema"]["properties"][field]["type"],
            "boolean"
        );
    }
    assert_eq!(
        packages_route["responseSchema"]["properties"]["runtime"]["required"],
        json!(["name", "language", "version"])
    );

    Ok(())
}

#[tokio::test]
async fn mounted_packages_endpoint_reports_native_rust_runtime_and_packages() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, packages) = send(&router, Method::GET, "/api/system/packages", None).await?;
    assert_eq!(status, StatusCode::OK, "{packages}");
    assert_eq!(packages["runtime"]["name"], "scarlett-server");
    assert_eq!(packages["runtime"]["language"], "Rust");
    assert_eq!(packages["runtime"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        packages["packages"],
        json!([
            {"name":"scarlett-core","version":env!("CARGO_PKG_VERSION")},
            {"name":"scarlett-runtime","version":env!("CARGO_PKG_VERSION")},
            {"name":"scarlett-server","version":env!("CARGO_PKG_VERSION")},
            {"name":"scarlett-web","version":env!("CARGO_PKG_VERSION")},
        ])
    );
    assert_eq!(packages["storageType"], "PostgreSQL");
    assert!(packages["isDev"].is_boolean());
    assert_eq!(packages["cmsEnabled"], false);
    assert_eq!(packages["liveKitConnectionRouteEnabled"], false);
    assert!(packages["observabilityEnabled"].is_boolean());
    assert!(!packages.to_string().contains("@scarlett/"), "{packages}");
    Ok(())
}
