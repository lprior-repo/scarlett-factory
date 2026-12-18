use super::*;
use tower::ServiceExt;

#[path = "platformtools.rs"]
mod platformtools;

fn platform_credentials_configured() -> bool {
    ["MASTRA_PLATFORM_ACCESS_TOKEN", "MASTRA_PLATFORM_SECRET_KEY"]
        .into_iter()
        .any(|name| {
            crate::launch_environment::var(name).is_some_and(|value| !value.trim().is_empty())
        })
}

fn platform_project_configured() -> bool {
    crate::launch_environment::var("MASTRA_PROJECT_ID")
        .is_some_and(|value| !value.trim().is_empty())
}

#[tokio::test]
async fn platform_connect_tools_routes_explain_missing_setup_without_calling_platform() -> TestResult
{
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let credentials = platform_credentials_configured();
    let project = platform_project_configured();

    if credentials && project {
        return Ok(());
    }

    let expected_reason = if credentials {
        "no_project_id"
    } else {
        "no_credentials"
    };
    let (status, listing) = send(
        &router,
        Method::GET,
        "/web/integrations/platform/connect-tools",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{listing}");
    assert_eq!(listing["error"], "connect_tools_off");
    assert_eq!(listing["reason"], expected_reason);
    assert!(listing["message"].as_str().is_some_and(|message| {
        if expected_reason == "no_credentials" {
            message.contains("no Mastra Platform credentials")
                && message.contains("MASTRA_PLATFORM_SECRET_KEY")
        } else {
            message.contains("no MASTRA_PROJECT_ID")
        }
    }));

    let (status, tools) = send(
        &router,
        Method::GET,
        "/web/integrations/platform/connect-tools/tools",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{tools}");
    assert_eq!(tools["error"], "connect_tools_off");
    assert_eq!(tools["reason"], expected_reason);
    assert_eq!(tools["message"], listing["message"]);
    Ok(())
}

#[tokio::test]
async fn mastra_gateway_connect_and_credits_are_local_auth_and_method_contracts() -> TestResult {
    let fx = fixture().await?;
    let router = catalog_router(&fx);

    let (status, credits) = send(
        &router,
        Method::GET,
        "/web/config/providers/mastra/credits",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{credits}");
    assert_eq!(
        credits,
        json!({
            "error": "The Mastra Gateway needs a Factory signed in with a Mastra account."
        })
    );

    let (status, connect) = send(
        &router,
        Method::POST,
        "/web/config/providers/mastra/connect",
        Some(json!(null)),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{connect}");
    assert_eq!(
        connect,
        json!({
            "error": "internal_error",
            "message": "Cannot read properties of null (reading 'scope')"
        })
    );

    let request = Request::builder()
        .method(Method::GET)
        .uri("/web/config/providers/mastra/connect")
        .header(header::HOST, "localhost")
        .header(header::ACCEPT, "application/json")
        .body(Body::empty())?;
    let response = router.clone().oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);

    let (status, headers, _) = raw(
        &router,
        Method::OPTIONS,
        "/web/config/providers/mastra/connect",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        headers
            .get(axum::http::header::ACCESS_CONTROL_ALLOW_METHODS)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|methods| methods.contains("POST"))
    );

    let (status, headers, _) = raw(
        &router,
        Method::OPTIONS,
        "/web/config/providers/mastra/credits",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        headers
            .get(axum::http::header::ACCESS_CONTROL_ALLOW_METHODS)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|methods| methods.contains("GET"))
    );
    Ok(())
}

#[tokio::test]
async fn jira_and_linear_status_report_disabled_or_missing_project_without_upstream_calls()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let credentials = platform_credentials_configured();
    let project = platform_project_configured();

    if !credentials {
        let (status, linear) = send(&router, Method::GET, "/web/linear/status", None).await?;
        assert_eq!(status, StatusCode::OK, "{linear}");
        assert_eq!(linear["enabled"], false);
        assert_eq!(linear["connected"], false);
        assert_eq!(linear["workspace"], Value::Null);
        assert_eq!(linear["reason"], "missing_config");
        assert_eq!(linear["diagnostics"]["linearAppConfigured"], false);
        assert_eq!(linear["diagnostics"]["factoryAuthEnabled"], true);
        assert_eq!(linear["diagnostics"]["appDbConfigured"], true);
    }

    if credentials && project {
        return Ok(());
    }
    let (status, jira) = send(&router, Method::GET, "/web/jira/status", None).await?;
    if credentials {
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{jira}");
        assert_eq!(jira["error"], "jira_fetch_failed");
        assert!(jira["message"].as_str().is_some_and(|message| {
            message.contains("Missing Mastra project id") && message.contains("MASTRA_PROJECT_ID")
        }));
    } else {
        assert_eq!(status, StatusCode::OK, "{jira}");
        assert_eq!(jira["enabled"], false);
        assert_eq!(jira["configured"], false);
        assert_eq!(jira["site"], Value::Null);
        assert_eq!(jira["reason"], "missing_config");
        assert_eq!(jira["diagnostics"]["jiraConfigured"], false);
        assert_eq!(jira["diagnostics"]["factoryAuthEnabled"], true);
        assert_eq!(jira["diagnostics"]["appDbConfigured"], true);
    }

    for path in ["/web/linear/status", "/web/jira/status"] {
        let (status, _, _) = raw(&router, Method::POST, path, Some(json!({}))).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    Ok(())
}
