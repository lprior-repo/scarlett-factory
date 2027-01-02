use super::*;
use super::super::{native_tests::{fixture, workflow, PROJECT}, start};

#[tokio::test]
async fn suspended_checkpoint_without_revision_can_resume() {
    let id = "legacy-suspension";
    let definition = workflow(id, json!({}), json!([
        {"id":"ask","type":"suspend","payload":{"question":"continue?"}}
    ]));
    let (_db, storage, definition) = fixture(id, definition, "legacy-run").await;
    let scope = StoredScope::new("org", PROJECT.parse().expect("project"), "user");
    let services = Services { storage: &storage, extensions: &Default::default(), headers: &HeaderMap::new() };
    let run = MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id: "legacy-run", project_id: Some(PROJECT) };
    let pending = start(&services, run, &json!({"inputData":42}), false).await.expect("start");
    assert_eq!(pending["status"], "suspended");
    sqlx::query("UPDATE public.scarlett_workflow_runs SET header = header - 'scarlettSuspension' WHERE workflow_name=$1 AND run_id=$2 AND project_id=$3")
        .bind(id).bind("legacy-run").bind(PROJECT).execute(&storage.pool).await.expect("legacy checkpoint");
    let (done, _) = replay(&services, &scope, id, "legacy-run", true, &json!({"resumeData":{"approved":true}})).await.expect("resume");
    assert_eq!(done["runId"], "legacy-run");
    assert_eq!(done["status"], "success");
    assert_eq!(done["result"], json!({"approved":true}));
}
