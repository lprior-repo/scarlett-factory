use super::*;

#[tokio::test]
async fn mounted_controller_goal_crud_persists_options_and_rejects_invalid_inputs() -> TestResult<()>
{
    const SESSION_ID: &str = "mounted-controller-goal-lifecycle";
    let fx = fixture().await?;
    let router = router_for(&fx).await?;

    let (status, missing_session) = send(
        &router,
        Method::GET,
        &format!("/api/agent-controller/code/sessions/{SESSION_ID}/goal"),
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{missing_session}");
    assert!(missing_session["error"].as_str().is_some());

    let (status, invalid_missing_objective) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{SESSION_ID}/goal"),
        Some(json!({})),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "{invalid_missing_objective}"
    );
    assert_eq!(invalid_missing_objective["error"], "Invalid request body");
    assert_eq!(invalid_missing_objective["issues"][0]["field"], "objective");

    let (status, invalid_objective) = send(
        &router,
        Method::POST,
        &format!("/api/agent-controller/code/sessions/{SESSION_ID}/goal"),
        Some(json!({"objective":42})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_objective}");
    assert_eq!(invalid_objective["issues"][0]["field"], "objective");

    let (status, created_session) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":SESSION_ID,"resourceId":"local"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created_session}");
    assert_eq!(created_session["sessionId"], SESSION_ID);
    assert_eq!(created_session["resourceId"], "local");
    assert!(created_session["threadId"].as_str().is_some());

    const OTHER_SESSION_ID: &str = "mounted-controller-goal-peer";
    let (status, other_session) = send(
        &router,
        Method::POST,
        "/api/agent-controller/code/sessions",
        Some(json!({"sessionId":OTHER_SESSION_ID,"resourceId":"local","threadId":"mounted-controller-peer-thread"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other_session}");
    assert_ne!(created_session["threadId"], other_session["threadId"]);
    let other_goal_path = format!("/api/agent-controller/code/sessions/{OTHER_SESSION_ID}/goal");
    let (status, other_goal) = send(
        &router,
        Method::POST,
        &other_goal_path,
        Some(json!({"objective":"Preserve another session's goal"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{other_goal}");
    let other_goal_id = other_goal["goal"]["id"]
        .as_str()
        .ok_or("peer controller goal did not include its id")?
        .to_owned();

    let goal_path = format!("/api/agent-controller/code/sessions/{SESSION_ID}/goal");
    let (status, missing_body) = send(&router, Method::POST, &goal_path, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{missing_body}");
    assert_eq!(missing_body["error"], "Invalid request body");
    assert_eq!(missing_body["issues"][0]["field"], "root");
    assert_eq!(
        missing_body["issues"][0]["message"],
        "Invalid input: expected object, received undefined"
    );
    let (status, initially_empty) = send(&router, Method::GET, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{initially_empty}");
    assert_eq!(initially_empty, json!({}));

    let (status, rejected_extra_field) = send(
        &router,
        Method::POST,
        &goal_path,
        Some(json!({"objective":"must not persist","bogus":1})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{rejected_extra_field}");
    assert_eq!(rejected_extra_field["error"], "Invalid request body");
    assert_eq!(rejected_extra_field["issues"][0]["field"], "bogus");
    let (status, empty_after_rejection) = send(&router, Method::GET, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{empty_after_rejection}");
    assert_eq!(empty_after_rejection, json!({}));

    let (status, no_op_update) =
        send(&router, Method::PUT, &goal_path, Some(json!({"maxRuns":2}))).await?;
    assert_eq!(status, StatusCode::OK, "{no_op_update}");
    assert_eq!(no_op_update, json!({}));
    let (status, still_empty) = send(&router, Method::GET, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{still_empty}");
    assert_eq!(still_empty, json!({}));

    let (status, created) = send(
        &router,
        Method::POST,
        &goal_path,
        Some(json!({"objective":"Ship the release notes","judgeModelId":"openai/fixture-goal-judge","maxRuns":4.0})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert_eq!(created["goal"]["objective"], "Ship the release notes");
    assert_eq!(created["goal"]["status"], "active");
    assert_eq!(created["goal"]["judgeModelId"], "openai/fixture-goal-judge");
    assert_eq!(created["goal"]["maxRuns"], 4);
    assert_eq!(created["goal"]["runsUsed"], 0);
    let goal_id = created["goal"]["id"]
        .as_str()
        .ok_or("created controller goal did not include its id")?;

    let (status, read_back) = send(&router, Method::GET, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{read_back}");
    assert_eq!(read_back["goal"], created["goal"]);
    assert!(read_back["goal"].get("activeDurationMs").is_none());
    assert_eq!(read_back["goal"]["id"], goal_id);
    assert_eq!(read_back["goal"]["objective"], "Ship the release notes");
    assert_eq!(
        read_back["goal"]["judgeModelId"],
        "openai/fixture-goal-judge"
    );
    assert_eq!(read_back["goal"]["maxRuns"], 4);

    let thread_id = created_session["threadId"]
        .as_str()
        .ok_or("session response omitted threadId")?;
    sqlx::query(
        r#"UPDATE scarlett_thread_state
           SET value = jsonb_set(value, '{updatedAt}', '1'::jsonb)
           WHERE "threadId" = $1 AND type = 'goal'"#,
    )
    .bind(thread_id)
    .execute(&fx.pool)
    .await?;
    let (status, identical_update) = send(
        &router,
        Method::PUT,
        &goal_path,
        Some(json!({
            "status":"active",
            "judgeModelId":"openai/fixture-goal-judge",
            "maxRuns":4
        })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{identical_update}");
    assert_eq!(identical_update["goal"]["updatedAt"], json!(1));
    let (status, after_identical_update) = send(&router, Method::GET, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after_identical_update}");
    assert_eq!(
        after_identical_update["goal"]["updatedAt"],
        identical_update["goal"]["updatedAt"]
    );

    let (status, rejected_update_extra_field) = send(
        &router,
        Method::PUT,
        &goal_path,
        Some(json!({"status":"paused","bogus":1})),
    )
    .await?;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "{rejected_update_extra_field}"
    );
    assert_eq!(rejected_update_extra_field["error"], "Invalid request body");
    assert_eq!(rejected_update_extra_field["issues"][0]["field"], "bogus");
    let (status, after_rejected_extra_update) =
        send(&router, Method::GET, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after_rejected_extra_update}");
    assert_eq!(after_rejected_extra_update["goal"]["status"], "active");
    assert_eq!(after_rejected_extra_update["goal"]["maxRuns"], 4);

    let (status, fractional_max_runs) = send(
        &router,
        Method::PUT,
        &goal_path,
        Some(json!({"maxRuns":0.5})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{fractional_max_runs}");
    assert_eq!(fractional_max_runs["issues"][0]["field"], "maxRuns");

    let (status, invalid_update) = send(
        &router,
        Method::PUT,
        &goal_path,
        Some(json!({"status":"invalid","maxRuns":"many"})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{invalid_update}");
    assert_eq!(invalid_update["error"], "Invalid request body");
    let invalid_fields = invalid_update["issues"]
        .as_array()
        .ok_or("invalid goal update did not report validation issues")?
        .iter()
        .filter_map(|issue| issue["field"].as_str())
        .collect::<Vec<_>>();
    assert!(invalid_fields.contains(&"status"), "{invalid_update}");
    assert!(invalid_fields.contains(&"maxRuns"), "{invalid_update}");
    let (status, unchanged_after_invalid_update) =
        send(&router, Method::GET, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{unchanged_after_invalid_update}");
    assert_eq!(unchanged_after_invalid_update["goal"]["status"], "active");
    assert_eq!(unchanged_after_invalid_update["goal"]["maxRuns"], 4);
    assert_eq!(
        unchanged_after_invalid_update["goal"]["judgeModelId"],
        "openai/fixture-goal-judge"
    );

    let (status, paused) = send(
        &router,
        Method::PUT,
        &goal_path,
        Some(json!({"status":"paused","judgeModelId":"openai/updated-fixture-judge","maxRuns":9})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{paused}");
    assert_eq!(paused["goal"]["id"], goal_id);
    assert_eq!(paused["goal"]["objective"], "Ship the release notes");
    assert_eq!(paused["goal"]["status"], "paused");
    assert_eq!(
        paused["goal"]["judgeModelId"],
        "openai/updated-fixture-judge"
    );
    assert_eq!(paused["goal"]["maxRuns"], 9);

    sqlx::query(
        r#"UPDATE scarlett_thread_state
           SET value = jsonb_set(jsonb_set(value, '{maxRuns}', 'null'::jsonb, true), '{pausedReason}', 'null'::jsonb, true)
           WHERE "threadId" = $1 AND type = 'goal'"#,
    )
    .bind(thread_id)
    .execute(&fx.pool)
    .await?;
    let persisted_before_optional_projection: Value = sqlx::query_scalar(
        r#"SELECT value FROM scarlett_thread_state WHERE "threadId" = $1 AND type = 'goal'"#,
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    let (status, nullable_options) = send(&router, Method::GET, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{nullable_options}");
    assert!(nullable_options["goal"].get("maxRuns").is_none());
    assert!(nullable_options["goal"].get("pausedReason").is_none());
    let persisted_after_optional_projection: Value = sqlx::query_scalar(
        r#"SELECT value FROM scarlett_thread_state WHERE "threadId" = $1 AND type = 'goal'"#,
    )
    .bind(thread_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(
        persisted_after_optional_projection,
        persisted_before_optional_projection
    );

    let (status, deleted) = send(&router, Method::DELETE, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted, json!({"ok":true}));
    let (status, after_delete) = send(&router, Method::GET, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{after_delete}");
    assert_eq!(after_delete, json!({}));
    let stored: Option<Value> = sqlx::query_scalar(
        r#"SELECT value FROM scarlett_thread_state WHERE "threadId" = $1 AND type = 'goal'"#,
    )
    .bind(thread_id)
    .fetch_optional(&fx.pool)
    .await?;
    assert_eq!(stored, None);
    let (status, other_goal_after_delete) =
        send(&router, Method::GET, &other_goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{other_goal_after_delete}");
    assert_eq!(other_goal_after_delete["goal"]["id"], other_goal_id);
    assert_eq!(
        other_goal_after_delete["goal"]["objective"],
        "Preserve another session's goal"
    );
    let (status, repeated_delete) = send(&router, Method::DELETE, &goal_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{repeated_delete}");
    assert_eq!(repeated_delete, json!({"ok":true}));
    Ok(())
}
