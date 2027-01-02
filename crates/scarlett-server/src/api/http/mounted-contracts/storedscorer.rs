use super::*;

const SCORER_ID: &str = "mounted-stored-scorer";

#[tokio::test]
async fn stored_scorer_rejects_reserved_ids() -> TestResult<()> {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    for body in [
        json!({"id":"answer-similarity","name":"Custom","type":"llm-judge","instructions":"Score"}),
        json!({"name":"Answer Similarity","type":"llm-judge","instructions":"Score"}),
    ] {
        let (status, response) = send(&router, Method::POST, "/api/stored/scorers", Some(body)).await?;
        assert_eq!(status, StatusCode::CONFLICT, "{response}");
    }
    let (status, response) = send(&router, Method::POST, "/api/stored/scorers", Some(json!({
        "id":"custom-similarity", "name":"Custom Similarity", "type":"llm-judge", "instructions":"Score"
    }))).await?;
    assert!(status.is_success(), "{status} {response}");
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scarlett_scorer_definitions WHERE id = 'answer-similarity'")
        .fetch_one(&fx.pool).await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn stored_scorer_create_rolls_back_parent_when_initial_version_fails() -> TestResult<()> {
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    sqlx::query(
        "ALTER TABLE scarlett_scorer_definition_versions ADD CONSTRAINT mounted_reject_scorer_version CHECK (name <> 'Reject scorer')",
    )
    .execute(&fx.pool)
    .await?;
    let (status, response) = send(
        &router,
        Method::POST,
        "/api/stored/scorers",
        Some(json!({
            "id": "rollback-scorer",
            "name": "Reject scorer",
            "type": "llm-judge",
            "instructions": "Score the answer",
            "scoreRange": {"min": 0, "max": 1}
        })),
    )
    .await?;
    assert_eq!(response["error"], "Internal Server Error");
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{response}");
    let parents: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_scorer_definitions WHERE id='rollback-scorer'",
    )
    .fetch_one(&fx.pool)
    .await?;
    let versions: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scarlett_scorer_definition_versions WHERE \"scorerDefinitionId\"='rollback-scorer'",
    )
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!((parents, versions), (0, 0));
    Ok(())
}

#[tokio::test]
async fn stored_scorer_detail_resolves_latest_without_publishing_it_in_the_list() -> TestResult<()>
{
    let fx = fixture().await?;
    let router = stored_router(&fx).await?;
    let created_body = json!({
        "id":SCORER_ID,
        "name":"Mounted scorer",
        "description":"Original description",
        "type":"llm-judge",
        "model":{"provider":"scarlett","name":"openai/fixture-judge"},
        "instructions":"Use the original rubric.",
        "scoreRange":{"min":0,"max":1},
        "metadata":{"origin":"mounted-contract"}
    });
    let (status, created) = send(
        &router,
        Method::POST,
        "/api/stored/scorers",
        Some(created_body),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["id"], SCORER_ID);
    assert_eq!(created["status"], "draft");
    assert_eq!(created["name"], "Mounted scorer");
    assert_eq!(created["instructions"], "Use the original rubric.");

    let (status, published_list) = send(&router, Method::GET, "/api/stored/scorers", None).await?;
    assert_eq!(status, StatusCode::OK, "{published_list}");
    let published = published_list["scorerDefinitions"]
        .as_array()
        .ok_or("missing scorerDefinitions")?;
    assert!(published.iter().all(|item| item["id"] != SCORER_ID));
    let (status, unpublished) = send(
        &router,
        Method::GET,
        "/api/stored/scorers/mounted-stored-scorer",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{unpublished}");
    assert_eq!(unpublished["status"], "draft");
    assert!(unpublished["activeVersionId"].is_null());
    assert_eq!(
        unpublished["resolvedVersionId"],
        created["resolvedVersionId"]
    );
    assert_eq!(unpublished["instructions"], "Use the original rubric.");

    let (status, draft_list) = send(
        &router,
        Method::GET,
        "/api/stored/scorers?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft_list}");
    assert!(
        draft_list["scorerDefinitions"]
            .as_array()
            .ok_or("missing scorerDefinitions")?
            .iter()
            .any(|item| item["id"] == SCORER_ID
                && item["instructions"] == "Use the original rubric.")
    );
    let (status, draft) = send(
        &router,
        Method::GET,
        "/api/stored/scorers/mounted-stored-scorer?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{draft}");
    assert_eq!(draft["scoreRange"], json!({"min":0,"max":1}));

    let patch = json!({
        "description":"Updated description",
        "instructions":"Use the revised rubric.",
        "metadata":{"reviewed":true}
    });
    let (status, updated) = send(
        &router,
        Method::PATCH,
        "/api/stored/scorers/mounted-stored-scorer",
        Some(patch),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["description"], "Updated description");
    assert_eq!(updated["instructions"], "Use the revised rubric.");
    assert_eq!(
        updated["model"],
        json!({"provider":"scarlett","name":"openai/fixture-judge"})
    );
    assert_eq!(updated["scoreRange"], json!({"min":0,"max":1}));
    assert_eq!(updated["metadata"]["origin"], "mounted-contract");
    let versions_path = "/api/stored/scorers/mounted-stored-scorer/versions";
    let (status, versions) = send(&router, Method::GET, versions_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{versions}");
    let latest_version = versions["versions"]
        .as_array()
        .and_then(|versions| versions.first())
        .ok_or("missing updated scorer version")?;
    assert_eq!(
        latest_version["changedFields"],
        json!([
            "name",
            "description",
            "type",
            "model",
            "instructions",
            "scoreRange"
        ])
    );
    assert_eq!(updated["metadata"]["reviewed"], true);

    let (status, reloaded) = send(
        &router,
        Method::GET,
        "/api/stored/scorers/mounted-stored-scorer?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reloaded}");
    assert_eq!(reloaded["description"], "Updated description");
    assert_eq!(reloaded["instructions"], "Use the revised rubric.");

    let (status, deleted) = send(
        &router,
        Method::DELETE,
        "/api/stored/scorers/mounted-stored-scorer",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["success"], true);
    assert_eq!(
        deleted["message"],
        "Scorer definition mounted-stored-scorer deleted successfully"
    );
    let (status, missing) = send(
        &router,
        Method::GET,
        "/api/stored/scorers/mounted-stored-scorer?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing}");
    let (status, after_delete) = send(
        &router,
        Method::GET,
        "/api/stored/scorers?status=draft",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{after_delete}");
    assert!(
        after_delete["scorerDefinitions"]
            .as_array()
            .ok_or("missing scorerDefinitions")?
            .iter()
            .all(|item| item["id"] != SCORER_ID)
    );
    Ok(())
}
