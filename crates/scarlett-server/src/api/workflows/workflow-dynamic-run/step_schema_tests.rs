use super::*;

#[tokio::test]
async fn declared_step_input_is_checked_before_tool_execution() {
    let id = "declared-step-input";
    let run_id = "declared-step-input-run";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"chunk","type":"tool","toolId":"chunk-document","inputSchema":{"type":"object","required":["content"]}}
    ]));
    let (_db, storage, definition) = native_tests::fixture(id, definition, run_id).await;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(native_tests::PROJECT) }, &json!({"inputData":{}}), false).await.expect("start");
    assert_eq!(result["status"], "failed");
    assert!(result["steps"]["chunk"]["error"].to_string().contains("inputSchema"));
    let digest = engine::fingerprint(&definition).expect("digest");
    let events = journal::read(&storage.pool, journal::RunKey { workflow: id, run: run_id, digest: &digest }).await.expect("journal");
    assert_eq!(scarlett_runtime::workflow::replay::inspect(&events).expect("replay")["status"], "failed");
}

#[test]
fn admission_checks_input_schema_against_previous_output() {
    let mut definition = json!({
        "id":"step-contract", "inputSchema":{"type":"string"}, "outputSchema":{},
        "graph":[{"id":"child","type":"workflow","workflowId":"other","inputSchema":{"type":"string"},"outputSchema":{"type":"number"}},
                 {"id":"tool","type":"tool","toolId":"chunk-document","inputSchema":{"type":"string"}}]
    });
    let error = scarlett_core::workflows::prepare(&definition).expect_err("incompatible input");
    assert!(error.contains("graph.1.inputSchema"));
    definition["graph"][1]["inputSchema"]["type"] = json!("number");
    assert!(scarlett_core::workflows::prepare(&definition).is_ok());
}
