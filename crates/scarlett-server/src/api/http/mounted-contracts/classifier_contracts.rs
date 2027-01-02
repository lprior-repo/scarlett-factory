use super::*;

#[tokio::test]
async fn classifier_definitions_persist_and_cannot_cross_projects() -> TestResult {
    let fx = fixture().await?;
    let first = seed_project(&fx, "hybrid").await?;
    let second = seed_project(&fx, "hybrid").await?;
    let app = catalog_router(&fx);
    let path = "/api/v1/classifiers";
    let definition = json!({
        "name":"Triage", "provider":"openai", "model":"gpt-4o-mini",
        "instructions":"Classify urgency", "labels":["urgent","routine"]
    });
    for name in [".", ".."] {
        let mut invalid = definition.clone();
        invalid["name"] = json!(name);
        assert_eq!(
            with_project(&app, Method::POST, path, &first, Some(invalid))
                .await?
                .0,
            StatusCode::BAD_REQUEST
        );
    }
    let mut duplicate = definition.clone();
    duplicate["labels"] = json!(["urgent", "urgent"]);
    assert_eq!(
        with_project(&app, Method::POST, path, &first, Some(duplicate))
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    let (status, created) =
        with_project(&app, Method::POST, path, &first, Some(definition.clone())).await?;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    assert_eq!(created["labels"], definition["labels"]);
    assert_eq!(
        with_project(&app, Method::POST, path, &first, Some(definition.clone()))
            .await?
            .0,
        StatusCode::CONFLICT
    );
    let id = created["id"].as_str().ok_or("missing classifier id")?;
    let by_id = format!("{path}/{id}");
    let by_name = format!("{path}/by-name/Triage");
    let restarted = catalog_router(&fx);
    assert_eq!(
        with_project(&restarted, Method::GET, path, &first, None).await?,
        (StatusCode::OK, json!({"data":[created.clone()]}))
    );
    let discovery = "/api/tools/list-available-classifiers/execute";
    assert_eq!(
        with_project(
            &restarted,
            Method::POST,
            discovery,
            &first,
            Some(json!({"data":{}}))
        )
        .await?,
        (StatusCode::OK, json!({"classifiers":[created.clone()]}))
    );
    assert_eq!(
        with_project(
            &restarted,
            Method::POST,
            discovery,
            &second,
            Some(json!({"data":{}}))
        )
        .await?,
        (StatusCode::OK, json!({"classifiers":[]}))
    );
    for lookup in [&by_id, &by_name] {
        assert_eq!(
            with_project(&restarted, Method::GET, lookup, &first, None).await?,
            (StatusCode::OK, created.clone())
        );
        assert_eq!(
            with_project(&restarted, Method::GET, lookup, &second, None)
                .await?
                .0,
            StatusCode::NOT_FOUND
        );
    }
    assert_eq!(
        with_project(&restarted, Method::GET, path, &second, None).await?,
        (StatusCode::OK, json!({"data":[]}))
    );
    assert_eq!(
        with_project(&restarted, Method::DELETE, &by_id, &second, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        with_project(&restarted, Method::POST, path, &second, Some(definition))
            .await?
            .0,
        StatusCode::CREATED
    );
    assert_eq!(
        with_project(&restarted, Method::DELETE, &by_id, &first, None)
            .await?
            .0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        with_project(&restarted, Method::GET, &by_name, &first, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        with_project(&restarted, Method::GET, &by_name, &second, None)
            .await?
            .0,
        StatusCode::OK
    );
    Ok(())
}

#[tokio::test]
async fn gateway_catalogue_exposes_gateway_identity_without_credentials() -> TestResult {
    let fx = fixture().await?;
    let project = seed_project(&fx, "user").await?;
    let app = catalog_router(&fx);
    let path = "/api/v1/gateways";
    let (status, body) = with_project(&app, Method::GET, path, &project, None).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({"data":[{"id":"netlify","providers":["netlify"],"configured":false}]})
    );
    assert_eq!(with_project(&app, Method::GET, path, &project, None).await?, (status, body.clone()));
    let unknown = uuid::Uuid::new_v4().to_string();
    assert_eq!(
        with_project(&app, Method::GET, path, &unknown, None)
            .await?
            .0,
        StatusCode::NOT_FOUND
    );
    Ok(())
}
