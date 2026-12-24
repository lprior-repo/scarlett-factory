use super::*;

#[tokio::test]
async fn persisted_agent_dependents_and_delete_keep_database_state_consistent() -> TestResult {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let target_id = "mounted-agentmut-target";
    let dependent_id = "mounted-agentmut-dependent";
    let draft_id = "mounted-agentmut-draft-dependent";
    let hidden_dependent_id = "mounted-agentmut-private-dependent";

    let (status, target) = send(
        &router,
        Method::POST,
        "/api/stored/agents",
        Some(json!({
            "id":target_id,
            "name":"Persisted target",
            "instructions":"Target instructions",
            "model":{"provider":"openai","name":"gpt-4o-mini"},
            "visibility":"public",
            "autoPublish":true
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{target}");
    assert_eq!(target["status"], "published");
    assert!(target["activeVersionId"].as_str().is_some());

    for (id, name, auto_publish) in [
        (dependent_id, "Published dependent", true),
        (draft_id, "Draft dependent", false),
        (hidden_dependent_id, "Private foreign dependent", true),
    ] {
        let (status, created) = send(
            &router,
            Method::POST,
            "/api/stored/agents",
            Some(json!({
                "id":id,
                "name":name,
                "instructions":"Delegate to target",
                "model":{"provider":"openai","name":"gpt-4o-mini"},
                "agents":{(target_id):{"id":target_id,"name":"Persisted target"}},
                "autoPublish":auto_publish
            })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{created}");
        assert_eq!(
            created["status"],
            if auto_publish { "published" } else { "draft" }
        );
        assert!(created["resolvedVersionId"].as_str().is_some());
    }
    sqlx::query("UPDATE scarlett_agents SET \"authorId\"=$2, visibility='private' WHERE id=$1")
        .bind(hidden_dependent_id)
        .bind("foreign-workspace")
        .execute(&fx.pool)
        .await?;

    for id in [target_id, dependent_id, draft_id, hidden_dependent_id] {
        let versions: i64 =
            sqlx::query_scalar("SELECT count(*) FROM scarlett_agent_versions WHERE \"agentId\"=$1")
                .bind(id)
                .fetch_one(&fx.pool)
                .await?;
        assert_eq!(versions, 1, "stored version missing for {id}");
    }

    let dependents_path = format!("/api/stored/agents/{target_id}/dependents");
    let (status, dependents) = send(&router, Method::GET, &dependents_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{dependents}");
    assert_eq!(
        dependents,
        json!({
            "dependents":[{"id":dependent_id,"name":"Published dependent"}],
            "hiddenCount":1
        })
    );

    sqlx::query("UPDATE scarlett_agents SET visibility='private' WHERE id=$1")
        .bind(target_id)
        .execute(&fx.pool)
        .await?;
    let (status, private_target_dependents) =
        send(&router, Method::GET, &dependents_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{private_target_dependents}");
    assert_eq!(
        private_target_dependents,
        json!({
            "dependents":[{"id":dependent_id,"name":"Published dependent"}],
            "hiddenCount":0
        })
    );

    let delete_path = format!("/api/stored/agents/{target_id}");
    let (status, refused) = send(&router, Method::DELETE, &delete_path, None).await?;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");
    assert!(
        refused["error"]
            .as_str()
            .is_some_and(|message| message.contains(dependent_id)),
        "{refused}"
    );

    let dependent_delete_path = format!("/api/stored/agents/{dependent_id}");
    let (status, removed) = send(&router, Method::DELETE, &dependent_delete_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{removed}");

    let (status, deleted) = send(&router, Method::DELETE, &delete_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(
        deleted,
        json!({"success":true,"message":format!("Agent {target_id} deleted successfully")})
    );

    let target_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM scarlett_agents WHERE id=$1")
        .bind(target_id)
        .fetch_one(&fx.pool)
        .await?;
    let target_versions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_agent_versions WHERE \"agentId\"=$1")
            .bind(target_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!((target_rows, target_versions), (0, 0));

    let dependent_rows: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_agents WHERE id=$1")
            .bind(dependent_id)
            .fetch_one(&fx.pool)
            .await?;
    let dependent_versions: i64 =
        sqlx::query_scalar("SELECT count(*) FROM scarlett_agent_versions WHERE \"agentId\"=$1")
            .bind(dependent_id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!((dependent_rows, dependent_versions), (0, 0));
    assert_eq!(
        send(&router, Method::GET, &delete_path, None).await?.0,
        StatusCode::NOT_FOUND
    );

    Ok(())
}
