use super::super::tests::{mounted_router, request};
use super::*;
use axum::http::Method;

#[tokio::test]
async fn workflow_schedule_create_returns_and_persists_normalized_schedule()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::super::ensure_schedule_storage(&pool).await?;
    let run_at = Utc::now().timestamp_millis() + 60_000;
    let body = json!({
        "id": " Create Workflow Schedule ",
        "workflowId": "code-agent-input-processor",
        "runAt": run_at,
        "inputData": {"phase":"input","messages":[]},
        "metadata": {"source": "test"}
    });
    let (status, returned) =
        request(&router, Method::POST, "/api/schedules", Some(body.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{returned}");
    assert_eq!(returned["id"], "schedule_create-workflow-schedule");
    assert_eq!(returned["runAt"], run_at);
    assert_eq!(returned["nextFireAt"], run_at);
    assert_eq!(returned["status"], "active");
    assert_eq!(returned["workflowId"], "code-agent-input-processor");
    assert_eq!(
        returned["inputData"],
        json!({"phase":"input","messages":[]})
    );
    assert_eq!(returned["metadata"]["source"], "test");
    let mut duplicate = body;
    duplicate["id"] = json!("schedule_create-workflow-schedule");
    duplicate["inputData"] = json!({"never":"replaces original"});
    assert_eq!(
        request(&router, Method::POST, "/api/schedules", Some(duplicate))
            .await?
            .0,
        StatusCode::CONFLICT
    );
    let path = "/api/schedules/schedule_create-workflow-schedule";
    assert_eq!(
        request(&router, Method::GET, path, None).await?,
        (StatusCode::OK, returned.clone())
    );
    let (status, updated) = request(
        &router,
        Method::PATCH,
        path,
        Some(json!({"metadata":{"source":"updated"}})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["nextFireAt"], run_at);
    assert!(updated.get("requestContext").is_none());
    assert_eq!(
        request(
            &router,
            Method::PATCH,
            path,
            Some(json!({"cron":"* * * * *"}))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        request(&router, Method::GET, path, None).await?,
        (StatusCode::OK, updated)
    );
    let (status, triggers) =
        request(&router, Method::GET, &format!("{path}/triggers"), None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(triggers["triggers"], json!([]));
    Ok(())
}

#[tokio::test]
async fn workflow_schedule_create_rejects_past_one_shot_without_persistence()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::super::ensure_schedule_storage(&pool).await?;
    let now = Utc::now().timestamp_millis();
    let base = json!({"id":"invalid-schedule","workflowId":"code-agent-input-processor","runAt":now + 60_000});
    for (field, value, issue) in [
        ("runAt", json!(now - 60_000), "runAt"),
        ("cron", json!("* * * * *"), "cron"),
        ("timezone", json!("Invalid/Zone"), "timezone"),
        ("id", json!("!@#$"), "id"),
        ("unexpected", json!(true), "root"),
        ("agentId", Value::Null, "root"),
    ] {
        let mut body = base.clone();
        body[field] = value;
        let (status, error) = request(&router, Method::POST, "/api/schedules", Some(body)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{field}: {error}");
        assert_eq!(error["issues"][0]["field"], issue, "{field}");
    }
    assert_eq!(
        request(&router, Method::GET, "/api/schedules", None).await?,
        (StatusCode::OK, json!({"schedules":[]}))
    );
    Ok(())
}

#[tokio::test]
async fn cron_schedule_ticks_through_worker_and_publishes_processor_run_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::super::ensure_schedule_storage(&pool).await?;

    let created_at = Utc::now().timestamp_millis();
    let body = json!({
        "id": "cron-worker-fixture",
        "workflowId": "code-agent-input-processor",
        "cron": "* * * * *",
        "timezone": "UTC",
        "inputData": {"phase": "input", "messages": []},
        "initialState": {"fixtureCounter": 7}
    });
    let (status, created) = request(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let first_slot = created["nextFireAt"]
        .as_i64()
        .ok_or("missing first fire slot")?;
    assert!(
        first_slot > created_at,
        "first cron slot must be strictly after creation"
    );
    assert_eq!(created["status"], "active");

    // The first occurrence fires exactly at its scheduled slot.
    assert!(super::super::schedule_worker::tick(&pool, first_slot).await?);

    assert_eq!(created["id"], "schedule_cron-worker-fixture");
    let path = "/api/schedules/schedule_cron-worker-fixture";
    let (status, schedule) = request(&router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{schedule}");
    assert_eq!(schedule["lastFireAt"], first_slot);
    let run_id = schedule["lastRunId"]
        .as_str()
        .ok_or("missing last run id")?
        .to_owned();
    assert!(run_id.starts_with("sched_"), "{run_id}");
    let second_slot = first_slot + 60_000;
    assert_eq!(
        schedule["nextFireAt"], second_slot,
        "cron cursor must roll to the next strictly-later slot"
    );
    assert_eq!(schedule["status"], "active");

    // The fired occurrence is published through the native workflow surfaces.
    let run_path = format!("/api/workflows/code-agent-input-processor/runs/{run_id}");
    let (status, run) = request(&router, Method::GET, &run_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["runId"], run_id);
    assert_eq!(run["status"], "success");
    assert_eq!(run["payload"], json!({"phase": "input", "messages": []}));
    assert_eq!(run["initialState"], json!({"fixtureCounter": 7}));
    let steps = run["steps"].as_object().ok_or("missing processor steps")?;
    assert_eq!(
        steps.len(),
        9,
        "input processor must execute all nine steps: {steps:?}"
    );
    assert!(steps.values().all(|step| {
        step["status"] == "success"
            && step["output"]["messageList"].is_object()
            && step["output"]["systemMessages"]
                .as_array()
                .is_some_and(|messages| messages.len() == 1)
    }));

    let (status, listed) = request(
        &router,
        Method::GET,
        "/api/workflows/code-agent-input-processor/runs",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let runs = listed["runs"].as_array().ok_or("missing runs")?;
    assert_eq!(runs.len(), 1);
    let snapshot = &runs[0]["snapshot"];
    assert_eq!(snapshot["runId"], run_id);
    assert_eq!(snapshot["status"], "success");
    assert_eq!(
        snapshot["scheduleTrigger"],
        json!({
            "scheduleId": "schedule_cron-worker-fixture",
            "scheduledFireAt": first_slot,
            "triggerKind": "schedule-fire"
        })
    );
    assert_eq!(
        snapshot["context"]["input"],
        json!({"phase": "input", "messages": []})
    );

    // The trigger record matches the fired occurrence and the saved run.
    let (status, triggers) =
        request(&router, Method::GET, &format!("{path}/triggers"), None).await?;
    assert_eq!(status, StatusCode::OK, "{triggers}");
    let rows = triggers["triggers"].as_array().ok_or("missing triggers")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["scheduleId"], "schedule_cron-worker-fixture");
    assert_eq!(rows[0]["runId"], run_id);
    assert_eq!(rows[0]["scheduledFireAt"], first_slot);
    assert_eq!(rows[0]["outcome"], "succeeded");
    assert_eq!(rows[0]["triggerKind"], "schedule-fire");
    assert!(
        rows[0]["actualFireAt"]
            .as_i64()
            .is_some_and(|actual| actual >= created_at)
    );

    // The consumed occurrence must not re-fire at the same cutoff.
    assert!(!super::super::schedule_worker::tick(&pool, first_slot).await?);

    // When the worker returns after several missed slots, it fires the stored
    // slot once, then schedules the first slot strictly after the current cutoff.
    let resumed_at = second_slot + 180_000;
    assert!(super::super::schedule_worker::tick(&pool, resumed_at).await?);
    assert!(!super::super::schedule_worker::tick(&pool, resumed_at).await?);
    let (status, schedule) = request(&router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{schedule}");
    assert_eq!(schedule["lastFireAt"], second_slot);
    assert_eq!(schedule["nextFireAt"], resumed_at + 60_000);

    let (status, triggers) =
        request(&router, Method::GET, &format!("{path}/triggers"), None).await?;
    assert_eq!(status, StatusCode::OK, "{triggers}");
    let rows = triggers["triggers"].as_array().ok_or("missing triggers")?;
    assert_eq!(rows.len(), 2);
    let fired: std::collections::HashSet<i64> = rows
        .iter()
        .filter_map(|row| row["scheduledFireAt"].as_i64())
        .collect();
    assert_eq!(
        fired,
        std::collections::HashSet::from([first_slot, second_slot])
    );
    assert!(rows.iter().all(|row| row["outcome"] == "succeeded"));
    Ok(())
}

#[tokio::test]
async fn workflow_schedule_create_rejects_unregistered_workflows_without_persistence()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::super::ensure_schedule_storage(&pool).await?;
    let run_at = Utc::now().timestamp_millis() + 60_000;
    let body = json!({
        "id": "unregistered-schedule",
        "workflowId": "no-native-workflow",
        "runAt": run_at
    });
    let (status, error) = request(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{error}");
    assert_eq!(error["error"], "Workflow \"no-native-workflow\" not found");
    assert_eq!(
        request(&router, Method::GET, "/api/schedules", None).await?,
        (StatusCode::OK, json!({"schedules":[]}))
    );
    Ok(())
}

#[tokio::test]
async fn registered_output_processor_schedule_runs_through_native_worker_executor()
-> Result<(), Box<dyn std::error::Error>> {
    let (db, router) = mounted_router().await?;
    let pool = sqlx::PgPool::connect(&db.url()).await?;
    super::super::ensure_schedule_storage(&pool).await?;
    let created_at = Utc::now().timestamp_millis();
    let input_data = json!({"phase": "outputStep", "messages": []});
    let body = json!({
        "id": "output-processor-worker-fixture",
        "workflowId": "code-agent-output-processor",
        "cron": "* * * * *",
        "timezone": "UTC",
        "inputData": input_data
    });
    let (status, created) = request(&router, Method::POST, "/api/schedules", Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    let first_slot = created["nextFireAt"]
        .as_i64()
        .ok_or("missing first fire slot")?;
    assert!(
        first_slot > created_at,
        "first cron slot must be after creation"
    );
    assert_eq!(created["status"], "active");
    assert!(super::super::schedule_worker::tick(&pool, first_slot).await?);

    let path = "/api/schedules/schedule_output-processor-worker-fixture";
    let (status, schedule) = request(&router, Method::GET, path, None).await?;
    assert_eq!(status, StatusCode::OK, "{schedule}");
    assert_eq!(schedule["lastFireAt"], first_slot);
    let run_id = schedule["lastRunId"]
        .as_str()
        .ok_or("missing last run id")?
        .to_owned();
    assert!(run_id.starts_with("sched_"), "{run_id}");
    assert_eq!(
        schedule["nextFireAt"],
        first_slot + 60_000,
        "cron cursor must roll to the next slot"
    );
    assert_eq!(schedule["status"], "active");

    let run_path = format!("/api/workflows/code-agent-output-processor/runs/{run_id}");
    let (status, run) = request(&router, Method::GET, &run_path, None).await?;
    assert_eq!(status, StatusCode::OK, "{run}");
    assert_eq!(run["runId"], run_id);
    assert_eq!(run["status"], "success");
    assert_eq!(run["payload"], input_data);
    let steps = run["steps"].as_object().ok_or("missing processor steps")?;
    assert_eq!(
        steps.len(),
        2,
        "output processor must execute both output steps: {steps:?}"
    );
    assert!(
        steps.values().all(|step| {
            step["status"] == "success" && step["output"]["messageList"].is_object()
        })
    );

    let (status, listed) = request(
        &router,
        Method::GET,
        "/api/workflows/code-agent-output-processor/runs",
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{listed}");
    let runs = listed["runs"].as_array().ok_or("missing runs")?;
    assert_eq!(runs.len(), 1);
    let snapshot = &runs[0]["snapshot"];
    assert_eq!(snapshot["runId"], run_id);
    assert_eq!(snapshot["status"], "success");
    assert_eq!(
        snapshot["scheduleTrigger"],
        json!({
            "scheduleId": "schedule_output-processor-worker-fixture",
            "scheduledFireAt": first_slot,
            "triggerKind": "schedule-fire"
        })
    );

    let (status, triggers) =
        request(&router, Method::GET, &format!("{path}/triggers"), None).await?;
    assert_eq!(status, StatusCode::OK, "{triggers}");
    let rows = triggers["triggers"].as_array().ok_or("missing triggers")?;
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["scheduleId"],
        "schedule_output-processor-worker-fixture"
    );
    assert_eq!(rows[0]["runId"], run_id);
    assert_eq!(rows[0]["scheduledFireAt"], first_slot);
    assert_eq!(rows[0]["outcome"], "succeeded");
    assert_eq!(rows[0]["triggerKind"], "schedule-fire");
    Ok(())
}
