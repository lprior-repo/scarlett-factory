use super::*;
use scarlett_runtime::pg::workflow_summary_list::{list_public_v2_workflow_runs, PublicWorkflowRunFilter};

async fn stored_run(storage: &ProjectReads, workflow: &str, resource: &str) -> anyhow::Result<Value> {
    let page = list_public_v2_workflow_runs(&storage.pool, PublicWorkflowRunFilter {
        workflow_name: workflow,
        project_id: native_tests::PROJECT,
        from_ms: None,
        to_ms: None,
        resource_id: Some(resource),
        status: None,
        summary: false,
        pagination: None,
    }).await?;
    assert_eq!(page.total, 1);
    assert_eq!(page.runs[0].resource_id.as_deref(), Some(resource));
    let other = list_public_v2_workflow_runs(&storage.pool, PublicWorkflowRunFilter {
        workflow_name: workflow,
        project_id: native_tests::PROJECT,
        from_ms: None,
        to_ms: None,
        resource_id: Some("unrelated-owner"),
        status: None,
        summary: false,
        pagination: None,
    }).await?;
    assert_eq!(other.total, 0);
    Ok(page.runs[0].snapshot.clone())
}

#[tokio::test]
async fn parallel_result_matches_persisted_run() -> anyhow::Result<()> {
    let id = "parallel-persisted-output";
    let run_id = "parallel-persisted-run";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"branches","type":"parallel","steps":[
            {"id":"left","type":"mapping","mapConfig":"{\"value\":{\"value\":17}}"},
            {"id":"right","type":"mapping","mapConfig":"{\"value\":{\"value\":\"ready\"}}"}
        ]}
    ]));
    let (_db, storage, definition) = native_tests::try_fixture(id, definition, run_id).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = native_tests::checked(start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(native_tests::PROJECT) }, &json!({"inputData":{},"resourceId":"parallel-owner"}), false).await).await?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["result"], json!({"left":{"value":17},"right":{"value":"ready"}}));
    let stored = stored_run(&storage, id, "parallel-owner").await?;
    assert_eq!(stored["runId"], run_id);
    assert_eq!(stored["result"], result["result"]);
    Ok(())
}

#[tokio::test]
async fn parallel_timer_children_are_journalled_and_replayed() -> anyhow::Result<()> {
    let id = "parallel-timer-progress";
    let run_id = "parallel-timer-progress-run";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"timers","type":"parallel","steps":[
            {"id":"first","type":"sleep","duration":0},
            {"id":"second","type":"sleepUntil","date":"2000-01-01T00:00:00Z"}
        ]}
    ]));
    let (_db, storage, definition) = native_tests::try_fixture(id, definition, run_id).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = native_tests::checked(start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(native_tests::PROJECT) }, &json!({"inputData":{"value":7}}), false).await).await?;
    assert_eq!(result["result"], json!({"first":{"value":7},"second":{"value":7}}));
    let digest = scarlett_core::workflows::engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let records = journal::read(&storage.pool, journal::RunKey { workflow: id, run: run_id, digest: &digest }).await?;
    let replayed = scarlett_runtime::workflow::replay::inspect(&records).map_err(anyhow::Error::msg)?;
    for (id, path) in [("first", "0/0"), ("second", "0/1")] {
        assert!(records.iter().any(|event| event["id"] == id && event["instancePath"] == path && event["step"]["output"] == json!({"value":7})));
        assert_eq!(replayed["steps"][id]["output"], json!({"value":7}));
    }
    Ok(())
}

#[tokio::test]
async fn resumed_run_keeps_resource_identity_in_storage() -> anyhow::Result<()> {
    let id = "suspended-resource-identity";
    let run_id = "suspended-resource-run";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"approval","type":"suspend","payload":{"question":"approve?"}},
        {"id":"answer","type":"mapping","mapConfig":"{\"approved\":{\"template\":\"${inputData.approved}\"}}"}
    ]));
    let (_db, storage, definition) = native_tests::try_fixture(id, definition, run_id).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = native_tests::checked(start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(native_tests::PROJECT) }, &json!({"inputData":{},"resourceId":"approval-owner"}), false).await).await?;
    assert_eq!(result["status"], "suspended");
    let before = stored_run(&storage, id, "approval-owner").await?;
    assert_eq!(before["runId"], run_id);
    assert_eq!(before["status"], "suspended");
    let scope = StoredScope::new("org", uuid::Uuid::parse_str(native_tests::PROJECT)?, "test");
    let request = axum::http::Request::builder().body(axum::body::Body::from(json!({"step":"approval","resumeData":{"approved":true}}).to_string()))?;
    let response = timetravel::handle(&storage, &scope, id, Some(run_id), "resume-async", request, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await?;
    let resumed: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(resumed["status"], "success");
    assert_eq!(resumed["runId"], run_id);
    assert_eq!(resumed["result"], json!({"approved":"true"}));
    let stored = stored_run(&storage, id, "approval-owner").await?;
    assert_eq!(stored["runId"], run_id);
    assert_eq!(stored["status"], "success");
    assert_eq!(stored["result"], resumed["result"]);
    Ok(())
}
