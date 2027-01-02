use super::*;

#[tokio::test]
async fn declared_step_input_is_checked_before_tool_execution() -> anyhow::Result<()> {
    let id = "declared-step-input";
    let run_id = "declared-step-input-run";
    let definition = native_tests::workflow(id, json!({}), json!([
        {"id":"chunk","type":"tool","toolId":"chunk-document","inputSchema":{"type":"object","required":["content"]}}
    ]));
    let (_db, storage, definition) = native_tests::try_fixture(id, definition, run_id).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = native_tests::checked(start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(native_tests::PROJECT) }, &json!({"inputData":{}}), false).await).await?;
    assert_eq!(result["status"], "failed");
    assert!(result["steps"]["chunk"]["error"].to_string().contains("inputSchema"));
    let digest = engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let events = journal::read(&storage.pool, journal::RunKey { workflow: id, run: run_id, digest: &digest }).await?;
    assert_eq!(scarlett_runtime::workflow::replay::inspect(&events).map_err(anyhow::Error::msg)?["status"], "failed");
    Ok(())
}

#[test]
fn admission_checks_loop_feedback_before_second_iteration() -> anyhow::Result<()> {
    let mut definition = json!({
        "id":"loop-contract", "inputSchema":{"type":"string"}, "outputSchema":{},
        "graph":[{"type":"loop","loopType":"dowhile","condition":true,"maxIterations":2,
            "step":{"id":"child","type":"workflow","workflowId":"other",
                "inputSchema":{"type":"string"},"outputSchema":{"type":"number"}}}]
    });
    let error = native_tests::failure(scarlett_core::workflows::prepare(&definition), "incompatible feedback")?;
    assert!(error.contains("graph.0.step.inputSchema"));
    definition["graph"][0]["maxIterations"] = json!(1);
    assert!(scarlett_core::workflows::prepare(&definition).is_ok());
    definition["graph"][0]["maxIterations"] = json!(2);
    definition["graph"][0]["step"]["outputSchema"]["type"] = json!("string");
    assert!(scarlett_core::workflows::prepare(&definition).is_ok());
    Ok(())
}

#[test]
fn admission_checks_input_schema_against_previous_output() -> anyhow::Result<()> {
    let mut definition = json!({
        "id":"step-contract", "inputSchema":{"type":"string"}, "outputSchema":{},
        "graph":[{"id":"child","type":"workflow","workflowId":"other","inputSchema":{"type":"string"},"outputSchema":{"type":"number"}},
                 {"id":"tool","type":"tool","toolId":"chunk-document","inputSchema":{"type":"string"}}]
    });
    let error = native_tests::failure(scarlett_core::workflows::prepare(&definition), "incompatible input")?;
    assert!(error.contains("graph.1.inputSchema"));
    definition["graph"][1]["inputSchema"]["type"] = json!("number");
    assert!(scarlett_core::workflows::prepare(&definition).is_ok());
    Ok(())
}
