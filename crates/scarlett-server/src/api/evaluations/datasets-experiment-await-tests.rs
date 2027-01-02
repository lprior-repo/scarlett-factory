use super::*;

const START: &str = "/api/datasets/ds/start-experiment";

#[tokio::test]
async fn start_and_wait_returns_all_outputs_and_rejoins_the_same_run() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let first = add_item(&router, supported_output(7)).await?;
    let second = add_item(&router, supported_output(19)).await?;
    let worker = Worker::start(&pool);
    let (status, completed) = timeout(WAIT, path_request(&router, Method::POST, START, managed_body())).await??;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(completed["experimentId"], "managed");
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["totalItems"], 2);
    assert_eq!(completed["succeededCount"], 2);
    assert_eq!(completed["failedCount"], 0);
    assert!(completed["completedAt"].is_string());
    let rows = completed["results"].as_array().ok_or("missing experiment results")?;
    assert_eq!(rows.len(), 2);
    for (item, step) in [(first, 7), (second, 19)] {
        let row = rows.iter().find(|row| row["itemId"] == item).ok_or("missing item result")?;
        assert_eq!(row["output"]["stepNumber"], step);
    }
    let (status, replay) = timeout(WAIT, path_request(&router, Method::POST, START, managed_body())).await??;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay, completed);
    worker.stop().await?;
    Ok(())
}

#[tokio::test]
async fn start_and_wait_requires_retry_identity() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    add_item(&router, supported_output(1)).await?;
    for id in [Value::Null, json!(""), json!("   "), json!(42), json!("x".repeat(257))] {
        let mut body = managed_body();
        body["id"] = id;
        let (status, response) = path_request(&router, Method::POST, START, body).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{response}");
    }
    let count: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM scarlett_experiments WHERE "datasetId"='ds' AND "projectId"=$1"#)
        .bind(PROJECT_ID).fetch_one(&pool).await?;
    assert_eq!(count, 0);
    Ok(())
}

#[tokio::test]
async fn start_and_wait_rejoins_after_disconnection() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let item = add_item(&router, supported_output(7)).await?;
    let hook = Arc::new(crate::units::datasets::managed::ManagedBeforeSettlement::default());
    let worker = Worker::start_with_hook(&pool, Some(hook.clone()));
    {
        let request = path_request(&router, Method::POST, START, managed_body());
        tokio::pin!(request);
        tokio::select! {
            result = &mut request => panic!("experiment returned before settlement: {:?}", result?),
            claimed = timeout(WAIT, hook.claimed.notified()) => { claimed?; },
        }
    }
    hook.resume.notify_one();
    let (status, completed) = timeout(WAIT, path_request(&router, Method::POST, START, managed_body())).await??;
    assert_eq!(status, StatusCode::OK, "{completed}");
    assert_eq!(completed["experimentId"], "managed");
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["results"][0]["itemId"], item);
    assert_eq!(completed["results"][0]["output"]["stepNumber"], 7);
    let count: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM scarlett_experiments WHERE "datasetId"='ds' AND "projectId"=$1"#)
        .bind(PROJECT_ID).fetch_one(&pool).await?;
    assert_eq!(count, 1);
    worker.stop().await?;
    Ok(())
}

#[tokio::test]
async fn start_and_wait_rejects_oversized_experiment_before_admission() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, _) = setup(&db).await?;
    for _ in 0..513 {
        add_item(&router, supported_output(1)).await?;
    }
    let (status, body) = path_request(&router, Method::POST, START, managed_body()).await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    let (status, body) = path_request(&router, Method::GET, EXPERIMENT_PATH, Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    Ok(())
}

#[tokio::test]
async fn start_and_wait_rejects_create_only_and_reports_cancellation() -> TestResult {
    let db = ReplayDb::start(ToolPaths::from_path()?).await?;
    let (router, pool) = setup(&db).await?;
    let mut draft = managed_body();
    draft["start"] = json!(false);
    let (status, body) = path_request(&router, Method::POST, START, draft).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let (status, body) = path_request(&router, Method::GET, EXPERIMENT_PATH, Value::Null).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");

    add_item(&router, supported_output(1)).await?;
    let hook = Arc::new(crate::units::datasets::managed::ManagedBeforeSettlement::default());
    let worker = Worker::start_with_hook(&pool, Some(hook.clone()));
    let request = path_request(&router, Method::POST, START, managed_body());
    tokio::pin!(request);
    tokio::select! {
        result = &mut request => panic!("experiment returned before settlement: {:?}", result?),
        claimed = timeout(WAIT, hook.claimed.notified()) => { claimed?; },
    }
    let (status, body) = path_request(&router, Method::POST, &format!("{EXPERIMENT_PATH}/cancel"), json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, cancelled) = timeout(WAIT, request).await??;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(cancelled["skippedCount"], 1);
    assert_eq!(cancelled["results"], json!([]));
    worker.stop().await?;
    Ok(())
}
