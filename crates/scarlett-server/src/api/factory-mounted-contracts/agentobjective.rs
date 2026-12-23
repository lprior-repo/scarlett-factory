use super::*;

#[tokio::test]
async fn mounted_agent_objective_lifecycle_scopes_mutations_and_rejects_invalid_input()
-> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let thread_id = format!("mounted-agent-objective-{}", uuid::Uuid::new_v4());
    let peer_thread_id = format!("mounted-agent-objective-peer-{}", uuid::Uuid::new_v4());
    for (id, resource_id) in [(&thread_id, "local"), (&peer_thread_id, "local")] {
        sqlx::query(
            r#"INSERT INTO scarlett_threads (id, "resourceId", title, "createdAt", "updatedAt")
               VALUES ($1, $2, 'objective contract fixture', now(), now())"#,
        )
        .bind(id)
        .bind(resource_id)
        .execute(&fx.pool)
        .await?;
    }
    let path = format!("/api/agents/code-agent/threads/{thread_id}/objective?resourceId=local");
    let peer_path =
        format!("/api/agents/code-agent/threads/{peer_thread_id}/objective?resourceId=local");

    let (status, created) = send(
        &router,
        Method::PUT,
        &path,
        Some(json!({"objective":"Ship the release notes","judgeModelId":"openai/fixture-judge","maxRuns":5})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["goal"]["objective"], "Ship the release notes");
    assert_eq!(created["goal"]["status"], "active");
    assert_eq!(created["goal"]["judgeModelId"], "openai/fixture-judge");
    assert_eq!(created["goal"]["maxRuns"], 5);
    assert_eq!(created["goal"]["runsUsed"], 0);
    assert_objective_response_fields(&created["goal"]);
    let goal_id = created["goal"]["id"]
        .as_str()
        .ok_or("created objective has no id")?
        .to_owned();

    let (status, peer_goal) = send(
        &router,
        Method::PUT,
        &peer_path,
        Some(json!({"objective":"Keep the peer objective"})),
    )
    .await?;
    assert_eq!(peer_goal["goal"]["objective"], "Keep the peer objective");
    assert_eq!(
        peer_goal["goal"]["maxRuns"],
        scarlett_core::contracts::goal::DEFAULT_GOAL_MAX_RUNS
    );
    assert_eq!(status, StatusCode::OK, "{peer_goal}");
    let peer_goal_id = peer_goal["goal"]["id"]
        .as_str()
        .ok_or("peer objective has no id")?
        .to_owned();

    let get_path = format!("/api/agents/code-agent/threads/{thread_id}/objective");
    let (status, read_back) = send(&router, Method::GET, &get_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{read_back}");
    assert_eq!(read_back["goal"]["id"], goal_id);
    assert_eq!(read_back["goal"]["objective"], "Ship the release notes");
    assert_eq!(read_back["goal"]["maxRuns"], 5);
    assert_objective_response_fields(&read_back["goal"]);

    let (status, extra_set_field) = send(
        &router,
        Method::PUT,
        &path,
        Some(json!({"objective":"must not be applied","unexpected":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{extra_set_field}");
    assert_eq!(extra_set_field["error"], "Invalid request body");
    assert_eq!(extra_set_field["issues"][0]["field"], "unexpected");
    let (status, extra_update_field) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({"status":"done","unexpected":true})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{extra_update_field}");
    assert_eq!(extra_update_field["error"], "Invalid request body");
    assert_eq!(extra_update_field["issues"][0]["field"], "unexpected");
    let (status, unchanged_after_extra_fields) =
        send(&router, Method::GET, &get_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged_after_extra_fields}");
    assert_eq!(unchanged_after_extra_fields["goal"]["id"], goal_id);
    assert_eq!(
        unchanged_after_extra_fields["goal"]["objective"],
        "Ship the release notes"
    );
    assert_eq!(unchanged_after_extra_fields["goal"]["status"], "active");
    assert_objective_response_fields(&unchanged_after_extra_fields["goal"]);

    let (status, invalid_set) =
        send(&router, Method::PUT, &path, Some(json!({"objective":42}))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_set}");
    assert_eq!(invalid_set["error"], "Invalid request body");
    assert_eq!(invalid_set["issues"][0]["field"], "objective");

    let (status, invalid_patch) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({"status":"invalid","maxRuns":"many"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_patch}");
    let issue_fields = invalid_patch["issues"]
        .as_array()
        .ok_or("invalid patch did not contain issues")?
        .iter()
        .filter_map(|issue| issue["field"].as_str())
        .collect::<Vec<_>>();
    assert!(issue_fields.contains(&"status"), "{invalid_patch}");
    assert!(issue_fields.contains(&"maxRuns"), "{invalid_patch}");
    let (status, unchanged) = send(&router, Method::GET, &get_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged}");
    assert_eq!(unchanged["goal"]["id"], goal_id);
    assert_eq!(unchanged["goal"]["status"], "active");
    assert_eq!(unchanged["goal"]["judgeModelId"], "openai/fixture-judge");
    assert_eq!(unchanged["goal"]["maxRuns"], 5);

    let (status, invalid_root) =
        send(&router, Method::PATCH, &path, Some(json!(["paused"]))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_root}");
    assert_eq!(invalid_root["issues"][0]["field"], "root");
    let (status, unchanged_after_invalid_root) =
        send(&router, Method::GET, &get_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged_after_invalid_root}");
    assert_eq!(unchanged_after_invalid_root["goal"]["status"], "active");

    let foreign_path =
        format!("/api/agents/code-agent/threads/{thread_id}/objective?resourceId=another-resource");
    let (status, foreign) = send(
        &router,
        Method::PATCH,
        &foreign_path,
        Some(json!({"status":"done"})),
    )
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{foreign}");
    assert_eq!(foreign["error"], "Access denied: thread resource mismatch");
    let (status, unchanged_after_foreign) = send(&router, Method::GET, &get_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged_after_foreign}");
    assert_eq!(unchanged_after_foreign["goal"]["status"], "active");
    assert_eq!(
        unchanged_after_foreign["goal"]["judgeModelId"],
        "openai/fixture-judge"
    );
    assert_eq!(unchanged_after_foreign["goal"]["maxRuns"], 5);

    let (status, paused) = send(
        &router,
        Method::PATCH,
        &path,
        Some(json!({"status":"paused","judgeModelId":"openai/updated-judge","maxRuns":9})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["goal"]["id"], goal_id);
    assert_eq!(paused["goal"]["objective"], "Ship the release notes");
    assert_eq!(paused["goal"]["status"], "paused");
    assert_eq!(paused["goal"]["judgeModelId"], "openai/updated-judge");
    assert_eq!(paused["goal"]["maxRuns"], 9);
    assert_objective_response_fields(&paused["goal"]);

    let (status, replaced) = send(
        &router,
        Method::PUT,
        &path,
        Some(json!({"objective":"Publish the release notes"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    assert_ne!(replaced["goal"]["id"], goal_id);
    assert_eq!(replaced["goal"]["objective"], "Publish the release notes");
    assert_eq!(replaced["goal"]["status"], "active");
    assert_eq!(
        replaced["goal"]["maxRuns"],
        scarlett_core::contracts::goal::DEFAULT_GOAL_MAX_RUNS
    );
    assert_objective_response_fields(&replaced["goal"]);

    let (status, missing_thread) = send(
        &router,
        Method::PATCH,
        "/api/agents/code-agent/threads/no-such-mounted-thread/objective",
        Some(json!({"status":"done"})),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_thread}");
    assert_eq!(missing_thread["error"], "Thread not found");

    let (status, missing_agent) = send(
        &router,
        Method::DELETE,
        &format!("/api/agents/no-such-objective-agent/threads/{thread_id}/objective"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_agent}");
    assert_eq!(missing_agent["error"], "Agent not found");

    let (status, deleted) = send(&router, Method::DELETE, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted, json!({}));
    let (status, cleared) = send(&router, Method::GET, &get_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{cleared}");
    assert_eq!(cleared, json!({}));
    let (status, peer_after_delete) = send(&router, Method::GET, &peer_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{peer_after_delete}");
    assert_eq!(peer_after_delete["goal"]["id"], peer_goal_id);
    assert_eq!(
        peer_after_delete["goal"]["objective"],
        "Keep the peer objective"
    );
    let (status, repeated_delete) = send(&router, Method::DELETE, &path, None).await?;
    assert_eq!(status, StatusCode::OK, "{repeated_delete}");
    assert_eq!(repeated_delete, json!({}));
    Ok(())
}

#[tokio::test]
async fn repeating_an_objective_keeps_its_id_and_usage() -> TestResult<()> {
    let fx = fixture().await?;
    let router = router_for(&fx).await?;
    let thread_id = "mounted-agent-objective-repeat";
    sqlx::query(
        r#"INSERT INTO scarlett_threads (id, "resourceId", title, "createdAt", "updatedAt")
           VALUES ($1, 'local', 'objective repeat fixture', now(), now())"#,
    )
    .bind(thread_id)
    .execute(&fx.pool)
    .await?;
    let path = format!("/api/agents/code-agent/threads/{thread_id}/objective");
    let body = json!({"objective":"Ship it","judgeModelId":"openai/fixture-judge","maxRuns":5});
    let put = |body: Value| send(&router, Method::PUT, &path, Some(body));

    let (first, second) = tokio::try_join!(put(body.clone()), put(body.clone()))?;
    assert_eq!((first.0, second.0), (StatusCode::OK, StatusCode::OK));
    let id = first.1["goal"]["id"].clone();
    assert!(id.is_string());
    assert_eq!(
        second.1["goal"]["id"], id,
        "a simultaneous repeat is the same goal"
    );
    sqlx::query(
        r#"UPDATE scarlett_thread_state
           SET value = value || '{"runsUsed":3,"activeDurationMs":4500,"startedAt":7,"status":"paused","pausedReason":"waiting"}'
           WHERE "threadId" = $1 AND type = 'goal'"#,
    )
    .bind(thread_id)
    .execute(&fx.pool)
    .await?;

    let fresh = router_for(&fx).await?;
    let (status, repeated) = send(&fresh, Method::PUT, &path, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{repeated}");
    assert_eq!(repeated["goal"]["id"], id);
    assert_eq!(repeated["goal"]["runsUsed"], 3);
    assert_eq!(repeated["goal"]["startedAt"], 7);
    assert_eq!(repeated["goal"]["status"], "active");
    assert!(repeated["goal"].get("pausedReason").is_none());
    assert_eq!(repeated["goal"]["maxRuns"], 5);
    let active: Value = sqlx::query_scalar(
        r#"SELECT value->'activeDurationMs' FROM scarlett_thread_state
           WHERE "threadId" = $1 AND type = 'goal'"#,
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(active, 4500);

    let (status, options) = put(json!({"objective":"Ship it","maxRuns":9})).await?;
    assert_eq!(status, StatusCode::OK, "{options}");
    assert_eq!(options["goal"]["id"], id);
    assert_eq!(options["goal"]["runsUsed"], 3);
    assert_eq!(options["goal"]["maxRuns"], 9);

    let (status, replaced) = put(json!({"objective":"Ship something else"})).await?;
    assert_eq!(status, StatusCode::OK, "{replaced}");
    assert_ne!(replaced["goal"]["id"], id);
    assert_eq!(replaced["goal"]["runsUsed"], 0);
    assert_ne!(replaced["goal"]["startedAt"], 7);
    Ok(())
}

fn assert_objective_response_fields(goal: &Value) {
    let fields = goal
        .as_object()
        .expect("objective response goal must be an object");
    assert!(
        fields.keys().all(|field| matches!(
            field.as_str(),
            "id" | "objective"
                | "status"
                | "runsUsed"
                | "maxRuns"
                | "judgeModelId"
                | "startedAt"
                | "updatedAt"
                | "pausedReason"
        )),
        "undeclared objective response field: {fields:?}"
    );
    for field in ["objective", "status"] {
        assert!(
            fields.get(field).is_some_and(Value::is_string),
            "{field} must be a string: {fields:?}"
        );
    }
    for field in ["runsUsed", "startedAt", "updatedAt"] {
        assert!(
            fields.get(field).is_some_and(Value::is_number),
            "{field} must be a number: {fields:?}"
        );
    }
    for field in ["id", "maxRuns", "judgeModelId", "pausedReason"] {
        assert!(
            fields.get(field).is_none_or(|value| match field {
                "id" | "judgeModelId" | "pausedReason" => value.is_string(),
                "maxRuns" => value.is_number(),
                _ => false,
            }),
            "{field} has the wrong type: {fields:?}"
        );
    }
    assert!(
        matches!(
            fields.get("status").and_then(Value::as_str),
            Some("active" | "paused" | "done")
        ),
        "status is outside the OpenAPI enum: {fields:?}"
    );
}
