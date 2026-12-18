use super::*;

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
