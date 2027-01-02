use super::*;
use ring::hmac;

#[tokio::test]
async fn unconfigured_github_webhook_is_hidden_without_writing_project_or_repository_rows()
-> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let before: (i64, i64, i64) = sqlx::query_as(
        "SELECT \
            (SELECT count(*) FROM projects), \
            (SELECT count(*) FROM factory_project_source_control_connections), \
            (SELECT count(*) FROM factory_project_repositories)",
    )
    .fetch_one(&fx.pool)
    .await?;

    let (status, _, body) = raw(
        &router,
        Method::POST,
        "/web/github/webhook",
        Some(json!({
            "action":"opened",
            "issue":{"number":731,"title":"Synthetic webhook fixture"},
            "repository":{"full_name":"fixture/repository"}
        })),
    )
    .await?;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body.as_ref(), b"404 Not Found");
    let after: (i64, i64, i64) = sqlx::query_as(
        "SELECT \
            (SELECT count(*) FROM projects), \
            (SELECT count(*) FROM factory_project_source_control_connections), \
            (SELECT count(*) FROM factory_project_repositories)",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after, before);
    Ok(())
}

#[tokio::test]
async fn github_token_without_webhook_secret_rejects_signed_delivery_without_writes() -> TestResult
{
    let fx = fixture().await?;
    let mut storage = crate::units::agent_controller::test_support::storage_at(&fx.url);
    storage.pool = fx.pool.clone();
    storage.integrations = &["github"];
    storage.native_features = true;
    storage.github_configured = true;
    storage.github_token = Some(std::sync::Arc::new(
        crate::units::github_collaborator::GithubTokenAuth::new(
            "synthetic-github-token-not-a-credential".to_owned(),
            None,
        )?,
    ));
    // This represents production's token-only GitHub configuration: it enables the route,
    // but has no webhook secret. Keep github_webhook_secret empty as in storage_at().
    let router = crate::units::test_app(storage);

    let before: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM factory_rule_ingress), \
                (SELECT count(*) FROM factory_work_items), \
                (SELECT count(*) FROM factory_work_item_sources)",
    )
    .fetch_one(&fx.pool)
    .await?;

    let body = serde_json::to_vec(&json!({
        "action":"opened",
        "installation":{"id":7101},
        "repository":{"id":9901,"full_name":"octo/repo"},
        "sender":{"login":"alice","type":"User"},
        "issue":{
            "number":731,
            "title":"Reject token-only GitHub configuration",
            "body":"A realistic issue payload signed for webhook delivery.",
            "state":"open",
            "html_url":"https://github.com/octo/repo/issues/731",
            "created_at":"2026-12-17T12:00:00Z",
            "user":{"login":"alice"},
            "assignees":[],
            "labels":[]
        }
    }))?;
    let key = hmac::Key::new(hmac::HMAC_SHA256, b"synthetic-external-webhook-secret");
    let digest = hmac::sign(&key, &body);
    let signature = format!(
        "sha256={}",
        digest
            .as_ref()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let request = Request::builder()
        .extension(crate::connection_metadata::loopback())
        .method(Method::POST)
        .uri("/web/github/webhook")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-github-event", "issues")
        .header("x-github-delivery", "9b0d2b91-7e84-44cd-b65f-7e8a77d2c121")
        .header("x-hub-signature-256", signature)
        .body(Body::from(body))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let response_body: Value =
        serde_json::from_slice(&to_bytes(response.into_body(), 64 * 1024).await?)?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{response_body}");
    assert_eq!(
        response_body,
        json!({
            "error":"unauthorized",
            "message":"GitHub webhook secret is not configured"
        })
    );

    let after: (i64, i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM factory_rule_ingress), \
                (SELECT count(*) FROM factory_work_items), \
                (SELECT count(*) FROM factory_work_item_sources)",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(after, before);
    Ok(())
}
