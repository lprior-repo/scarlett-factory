use super::*;
use axum::http::HeaderMap;
use replay_db_rs::{ReplayDb, ToolPaths};
use scarlett_runtime::{
    pg::workflow_schema,
    workflow::{journal, replay},
};
use serde_json::{Value, json};

pub(super) const PROJECT: &str = "11111111-1111-1111-1111-111111111111";

#[tokio::test]
async fn workflow_tool_consumes_previous_output_and_journals_success_and_failure() -> anyhow::Result<()> {
    for (suffix, media_type, expected) in [
        ("valid", "text/plain", Some(json!({"chunks":["The preserved passage."]}))),
        ("invalid", "unsupported", None),
    ] {
        let id = format!("document-workflow-{suffix}");
        let run_id = format!("document-run-{suffix}");
        let input = json!({"content":"The preserved passage.","mediaType":media_type,"maxChunkChars":256});
        let definition = workflow(&id, json!({}), json!([
            {"id":"prepare","type":"mapping","mapConfig":serde_json::to_string(&json!({
                "content":{"value":input["content"]},
                "mediaType":{"value":input["mediaType"]},
                "maxChunkChars":{"value":input["maxChunkChars"]}
            }))?},
            {"id":"chunk","type":"tool","toolId":"chunk-document"}
        ]));
        let (_db, storage, definition) = try_fixture(&id, definition, &run_id).await?;
        let mut headers = HeaderMap::new();
        headers.insert("host", axum::http::HeaderValue::from_static("localhost"));
        let extensions = axum::http::Extensions::new();
        let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
        let result = checked(start(&services, MountedRun {
            pool: &storage.pool, workflow_id: &id, workflow: &definition,
            run_id: &run_id, project_id: Some(PROJECT),
        }, &json!({"inputData":{"content":"must be replaced"}}), false).await).await?;
        assert_eq!(result["steps"]["chunk"]["input"], input);
        let digest = scarlett_core::workflows::engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
        let records = journal::read(&storage.pool, journal::RunKey {
            workflow: &id, run: &run_id, digest: &digest,
        }).await?;
        let persisted = replay::inspect(&records).map_err(anyhow::Error::msg)?;
        match expected {
            Some(output) => {
                assert_eq!(result["status"], "success");
                assert_eq!(result["result"], output);
                assert_eq!(persisted["steps"]["chunk"]["output"], output);
            }
            None => {
                assert_eq!(result["status"], "failed");
                assert_eq!(persisted["status"], "failed");
                assert!(result["steps"]["chunk"]["error"].to_string().contains("400"));
            }
        }
    }
    Ok(())
}

pub(super) fn workflow(id: &str, metadata: Value, graph: Value) -> Value {
    json!({
        "id": id,
        "description": "native integration fixture",
        "metadata": metadata,
        "inputSchema": {},
        "outputSchema": {},
        "stateSchema": null,
        "requestContextSchema": null,
        "graph": graph,
        "schedule": null,
        "status": "active",
        "source": "test",
        "authorId": null,
        "createdAt": "2026-01-01T00:00:00",
        "updatedAt": "2026-01-01T00:00:00"
    })
}

pub(super) async fn fixture_definition(
    id: &str,
    definition: Value,
) -> anyhow::Result<(ReplayDb, ProjectReads, Value)> {
    let db = ReplayDb::start(ToolPaths::from_path()?)
        .await?;
    let storage =
        crate::units::agent_controller::test_support::storage_at(&db.url());
    workflow_schema::initialize_public_workflow_schema(&storage.pool)
        .await?;
    sqlx::query("CREATE TABLE IF NOT EXISTS public.scarlett_workflow_definitions (id TEXT PRIMARY KEY, description TEXT, metadata JSONB, \"inputSchema\" JSONB NOT NULL, \"outputSchema\" JSONB NOT NULL, \"stateSchema\" JSONB, \"requestContextSchema\" JSONB, graph JSONB NOT NULL, schedule JSONB, status TEXT NOT NULL, source TEXT NOT NULL, \"authorId\" TEXT, \"createdAt\" TIMESTAMP NOT NULL, \"updatedAt\" TIMESTAMP NOT NULL)").execute(&storage.pool).await?;
    sqlx::query("INSERT INTO public.scarlett_workflow_definitions (id, description, metadata, \"inputSchema\", \"outputSchema\", \"stateSchema\", \"requestContextSchema\", graph, schedule, status, source, \"authorId\", \"createdAt\", \"updatedAt\") VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,CURRENT_TIMESTAMP,CURRENT_TIMESTAMP)").bind(id).bind("native integration fixture").bind(&definition["metadata"]).bind(&definition["inputSchema"]).bind(&definition["outputSchema"]).bind(&definition["stateSchema"]).bind(&definition["requestContextSchema"]).bind(&definition["graph"]).bind(&definition["schedule"]).bind("active").bind("test").bind(Option::<String>::None).execute(&storage.pool).await?;
    Ok((db, storage, definition))
}

pub(super) async fn try_fixture(
    id: &str,
    definition: Value,
    run: &str,
) -> anyhow::Result<(ReplayDb, ProjectReads, Value)> {
    let (db, storage, definition) = fixture_definition(id, definition).await?;
    crate::units::workflows::persist_prepared_run(
        MountedRun {
            pool: &storage.pool,
            workflow_id: id,
            workflow: &definition,
            run_id: run,
            project_id: Some(PROJECT),
        },
        None,
    )
    .await?;
    Ok((db, storage, definition))
}

#[tokio::test]
async fn foreach_branches_preserve_prior_results_and_merge_only_written_results() -> anyhow::Result<()> {
    let id = "foreach-branch-results";
    let run_id = "foreach-branch-results-run";
    let definition = workflow(id, json!({}), json!([
        {"id":"seed","type":"sleep","duration":0},
        {"id":"items","type":"foreach","opts":{"concurrency":2},"step":{
            "id":"choice","type":"conditional","predicates":[{"op":"ne","left":{"path":"inputData.n"},"right":{"value":4}},true],"steps":[
                {"id":"written","type":"sleep","duration":0},
                {"id":"other","type":"sleep","duration":0}
            ]
        }},
        {"id":"read","type":"mapping","mapConfig":"{\"value\":{\"step\":\"written\",\"path\":\"n\"}}"}
    ]));
    let (_db, storage, definition) = try_fixture(id, definition, run_id).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = checked(start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(PROJECT) }, &json!({"inputData":[{"n":1},{"n":2},{"n":3},{"n":4}]}), false).await).await?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["result"], json!({"value":3}));
    Ok(())
}

#[tokio::test]
async fn repeated_execution_preserves_resource_identity_for_filtered_run_reads() -> anyhow::Result<()> {
    use scarlett_runtime::pg::workflow_summary_list::{PublicWorkflowRunFilter, list_public_v2_workflow_runs};
    let id = "repeated-resource-identity";
    let run_id = "repeated-resource-run";
    let definition = workflow(id, json!({}), json!([
        {"id":"items","type":"foreach","step":{"id":"copy","type":"mapping","mapConfig":"{\"name\":{\"template\":\"${inputData.name}\"}}"}}
    ]));
    let (_db, storage, definition) = try_fixture(id, definition, run_id).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = checked(start(&services, MountedRun { pool:&storage.pool, workflow_id:id, workflow:&definition, run_id, project_id:Some(PROJECT) }, &json!({"inputData":[{"name":"first"},{"name":"second"}],"resourceId":"item-owner"}), false).await).await?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["result"], json!([{"name":"first"},{"name":"second"}]));
    for (resource, expected) in [("item-owner", 1), ("other-owner", 0)] {
        let page = list_public_v2_workflow_runs(&storage.pool, PublicWorkflowRunFilter { workflow_name:id, project_id:PROJECT, from_ms:None, to_ms:None, resource_id:Some(resource), status:None, summary:false, pagination:None }).await?;
        assert_eq!(page.total, expected);
        if expected == 1 {
            assert_eq!(page.runs[0].run_id, run_id);
            assert_eq!(page.runs[0].resource_id.as_deref(), Some("item-owner"));
            assert_eq!(page.runs[0].snapshot["result"], result["result"]);
        }
    }
    Ok(())
}

#[tokio::test]
async fn suspended_run_keeps_its_identifier_when_resumed_with_a_result() -> anyhow::Result<()> {
    let id = "suspension-identity";
    let run_id = "suspension-identity-run";
    let definition = workflow(id, json!({}), json!([
        {"id":"approval","type":"suspend","payload":{"question":"approve?"}},
        {"id":"answer","type":"mapping","mapConfig":"{\"approved\":{\"template\":\"${inputData.approved}\"}}"}
    ]));
    let (_db, storage, definition) = try_fixture(id, definition, run_id).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = checked(start(&services, MountedRun { pool:&storage.pool, workflow_id:id, workflow:&definition, run_id, project_id:Some(PROJECT) }, &json!({"inputData":{}}), false).await).await?;
    assert_eq!(result["status"], "suspended");
    assert_eq!(result["runId"], run_id);
    let scope = StoredScope::new("org", uuid::Uuid::parse_str(PROJECT)?, "test");
    let request = axum::http::Request::builder().body(axum::body::Body::from(json!({"step":"approval","resumeData":{"approved":true}}).to_string()))?;
    let response = timetravel::handle(&storage, &scope, id, Some(run_id), "resume-async", request, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await?;
    let resumed: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(resumed["runId"], run_id);
    assert_eq!(resumed["status"], "success");
    assert_eq!(resumed["result"], json!({"approved":"true"}));
    Ok(())
}

#[tokio::test]
async fn resumed_stream_excludes_retained_steps_and_preserves_call_identity() -> anyhow::Result<()> {
    let id = "resume-stream-proof";
    let run_id = "resume-stream-proof-run";
    let definition = workflow(id, json!({}), json!([
        {"id":"prefix","type":"mapping","mapConfig":"{\"value\":{\"value\":\"ready\"}}"},
        {"id":"approval","type":"suspend","payload":{"question":"approve?"}},
        {"id":"answer","type":"mapping","mapConfig":"{\"approved\":{\"template\":\"${inputData.approved}\"}}"}
    ]));
    let (_db, storage, definition) = try_fixture(id, definition, run_id).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let suspended = checked(start(&services, MountedRun { pool: &storage.pool, workflow_id: id, workflow: &definition, run_id, project_id: Some(PROJECT) }, &json!({"inputData":{}}), false).await).await?;
    assert_eq!(suspended["status"], "suspended");
    let scope = StoredScope::new("org", uuid::Uuid::parse_str(PROJECT)?, "test");
    let request = axum::http::Request::builder().body(axum::body::Body::from(json!({"step":"approval","resumeData":{"approved":true}}).to_string()))?;
    let response = timetravel::handle(&storage, &scope, id, Some(run_id), "resume-stream", request, &headers).await;
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1_048_576).await?;
    let text = std::str::from_utf8(&bytes)?;
    let events: Vec<Value> = text.split('\u{1e}').filter(|part| !part.is_empty()).map(serde_json::from_str).collect::<Result<_, _>>()?;
    let steps: Vec<&Value> = events.iter().filter(|event| event["type"] == "workflow-step-result").collect();
    assert_eq!(steps.iter().map(|event| event["payload"]["id"].as_str()).collect::<Vec<_>>(), vec![Some("approval"), Some("answer")]);
    for (index, event) in steps.iter().enumerate() {
        let payload = &event["payload"];
        let record = json!({"startedAt":payload["startedAt"],"endedAt":payload["endedAt"],"status":payload["status"],"output":payload["output"]});
        let expected = workflow_stream::workflow_step_events(id, run_id, payload["id"].as_str().ok_or_else(|| anyhow::anyhow!("step id"))?, &record, index + 1);
        let expected: Value = serde_json::from_str(&expected[1])?;
        assert_eq!(payload["stepCallId"], expected["payload"]["stepCallId"]);
    }
    assert_eq!(events.last().ok_or_else(|| anyhow::anyhow!("missing finish"))?["payload"]["finalWorkflowResult"], json!({"approved":"true"}));
    Ok(())
}

#[tokio::test]
async fn native_start_composes_nested_mappings_and_orders_outputs_once() -> anyhow::Result<()> {
    let id = "composed-native-mapping";
    let definition = workflow(id, json!({}), json!([
        {"type":"mapping","id":"first","mapConfig": "{\"value\":{\"value\":\"level1\"}}"},
        {"type":"sequence","id":"nested","steps":[
            {"type":"mapping","id":"second","mapConfig":"{\"value\":{\"template\":\"${inputData.value}-level2\"}}"},
            {"type":"mapping","id":"third","mapConfig":"{\"value\":{\"template\":\"${inputData.value}-level3\"}}"}
        ]}
    ]));
    for ordinal in 0..3 {
        let run_id = format!("composed-run-{ordinal}");
        let (_db, storage, definition) = try_fixture(id, definition.clone(), &run_id).await?;
        let headers = HeaderMap::new();
        let extensions = axum::http::Extensions::new();
        let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
        let result = checked(start(&services, MountedRun { pool: &storage.pool, workflow_id:id, workflow:&definition, run_id:&run_id, project_id:Some(PROJECT) }, &json!({"inputData":{}}), false).await).await?;
        assert_eq!(result["status"], "success");
        assert_eq!(result["result"], json!({"value":"level1-level2-level3"}));
        assert_eq!(result["steps"]["first"]["output"], json!({"value":"level1"}));
        assert_eq!(result["steps"]["second"]["output"], json!({"value":"level1-level2"}));
        assert_eq!(result["steps"]["third"]["output"], result["result"]);
        assert_eq!(result["stepExecutionPath"], json!(["first","nested","second","third"]));
    }
    Ok(())
}

#[tokio::test]
#[ignore]
async fn absolute_timer_completes_and_passes_input_to_the_next_step() -> anyhow::Result<()> {
    let id = "absolute-timer-integration";
    let run_id = "absolute-timer-run";
    let graph = json!([
        {"id":"wait","type":"sleepUntil","date":"2000-01-01T00:00:00Z"},
        {"id":"consume","type":"mapping","mapConfig":"{\"seen\":{\"step\":\"wait\",\"path\":\"marker\"}}"}
    ]);
    let (_db, storage, definition) = try_fixture(
        id,
        workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph),
        run_id,
    ).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: Some(PROJECT),
    };
    let result = checked(start(&services, run, &json!({"inputData":{"marker":"kept"}}), false)
        .await).await?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["steps"]["wait"]["output"], json!({"marker":"kept"}));
    assert_eq!(result["result"], json!({"seen":"kept"}));
    assert_eq!(result["stepExecutionPath"], json!(["wait", "consume"]));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn input_expression_timer_resolves_its_date_once_and_passes_input_on() -> anyhow::Result<()> {
    let id = "expression-timer-integration";
    let run_id = "expression-timer-run";
    let graph = json!([
        {"id":"wait","type":"sleepUntil","date":"${inputData.when}"},
        {"id":"consume","type":"mapping","mapConfig":"{\"seen\":{\"step\":\"wait\",\"path\":\"marker\"}}"}
    ]);
    let (_db, storage, definition) = try_fixture(
        id,
        workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph),
        run_id,
    ).await?;
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: Some(PROJECT),
    };
    let result = checked(start(&services, run, &json!({"inputData":{"when":"2000-01-01T00:00:00Z","marker":"kept"}}), false)
        .await).await?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["steps"]["wait"]["output"], json!({"when":"2000-01-01T00:00:00Z","marker":"kept"}));
    assert_eq!(result["result"], json!({"seen":"kept"}));
    Ok(())
}

#[tokio::test]
#[ignore]
async fn native_start_writes_output_path_storage_and_replay() -> anyhow::Result<()> {
    let id = "native-dynamic-integration";
    let run_id = "native-run";
    let graph = json!([
        {"id":"waits","type":"parallel","steps":[
            {"id":"left","type":"sleep","duration":0},
            {"id":"right","type":"sleep","duration":0}
        ]},
        {"id":"result","type":"mapping","mapConfig":"{\"value\":{\"value\":\"done\"}}"}
    ]);
    let (db, storage, definition) = try_fixture(
        id,
        workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph),
        run_id,
    )
    .await?;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    let result = checked(start(&services, run, &json!({"inputData":{}}), false)
        .await).await?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["result"], json!({"value":"done"}));
    assert_eq!(
        result["stepExecutionPath"],
        json!(["waits", "left", "right", "result"])
    );
    let stored: Value = sqlx::query_scalar(
        "SELECT header FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(stored["result"], json!({"value":"done"}));
    let stored_project: Option<String> = sqlx::query_scalar(
        "SELECT project_id FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(stored_project.as_deref(), Some(PROJECT));
    let digest = scarlett_core::workflows::engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let records = journal::read(
        &storage.pool,
        journal::RunKey {
            workflow: id,
            run: run_id,
            digest: &digest,
        },
    )
    .await?;
    assert_eq!(
        replay::inspect(&records).map_err(anyhow::Error::msg)?["status"],
        "success"
    );
    drop(db);
    Ok(())
}

#[tokio::test]
async fn native_start_preserves_request_context_across_steps_and_sleep() -> anyhow::Result<()> {
    let id = "context-timer-integration";
    let run_id = "context-timer-run";
    let graph = json!([
        {"id":"first","type":"mapping","mapConfig":"{\"context\":{\"requestContextPath\":\"tenant\"}}"},
        {"id":"wait","type":"sleep","duration":0},
        {"id":"second","type":"mapping","mapConfig":"{\"context\":{\"requestContextPath\":\"tenant\"},\"previous\":{\"step\":\"first\",\"path\":\"context\"}}"}
    ]);
    let (db, storage, definition) = try_fixture(
        id,
        workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph),
        run_id,
    ).await?;
    let run = MountedRun {
        pool: &storage.pool, workflow_id: id, workflow: &definition,
        run_id, project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = checked(start(&services, run, &json!({"inputData":{},"requestContext":{"tenant":{"id":"acme","level":3}}}), false)
        .await).await?;
    let tenant = json!({"id":"acme","level":3});
    assert_eq!(result["status"], "success");
    assert_eq!(result["stepExecutionPath"], json!(["first", "wait", "second"]));
    assert_eq!(result["steps"]["first"]["output"], json!({"context":tenant}));
    assert_eq!(result["steps"]["wait"]["output"], json!({"context":tenant}));
    assert_eq!(result["result"], json!({"context":tenant,"previous":tenant}));
    drop(db);
    Ok(())
}

#[tokio::test]
async fn native_sleep_step_passes_its_input_through_and_records_the_step() -> anyhow::Result<()> {
    let id = "sleep-step-integration";
    let run_id = "sleep-step-run";
    let graph = json!([{ "id":"nap", "type":"sleep", "duration":0 }]);
    let (db, storage, definition) = try_fixture(
        id, workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph), run_id,
    ).await?;
    let run = MountedRun {
        pool: &storage.pool, workflow_id: id, workflow: &definition,
        run_id, project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = checked(start(&services, run, &json!({"inputData":{"marker":"kept"}}), false)
        .await).await?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["result"], json!({"marker":"kept"}));
    assert_eq!(result["steps"]["nap"]["status"], "success");
    assert_eq!(result["steps"]["nap"]["output"], json!({"marker":"kept"}));
    assert_eq!(result["stepExecutionPath"], json!(["nap"]));
    drop(db);
    Ok(())
}

#[tokio::test]
async fn native_sleep_inside_selected_conditional_branch_runs_and_skips_the_other() -> anyhow::Result<()> {
    let id = "conditional-sleep-integration";
    let run_id = "conditional-sleep-run";
    let graph = json!([
        {"id":"choice","type":"conditional","predicates":[true,false],"steps":[
            {"id":"nap","type":"sleep","duration":0},
            {"id":"skipped","type":"sleep","duration":0}
        ]},
        {"id":"result","type":"mapping","mapConfig":"{\"seen\":{\"step\":\"nap\",\"path\":\"marker\"}}"}
    ]);
    let (db, storage, definition) = try_fixture(
        id, workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph), run_id,
    ).await?;
    let run = MountedRun {
        pool: &storage.pool, workflow_id: id, workflow: &definition,
        run_id, project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = checked(start(&services, run, &json!({"inputData":{"marker":"kept"}}), false)
        .await).await?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["steps"]["nap"]["output"], json!({"marker":"kept"}));
    assert!(result["steps"].get("skipped").is_none());
    assert_eq!(result["result"], json!({"seen":"kept"}));
    assert_eq!(result["stepExecutionPath"], json!(["choice", "nap", "result"]));
    drop(db);
    Ok(())
}

#[tokio::test]
async fn native_step_failure_retains_input_and_timestamps() -> anyhow::Result<()> {
    let id = "mapping-failure-integration";
    let run_id = "mapping-failure-run";
    let graph = json!([
        {"id":"first","type":"mapping","mapConfig":"{\"value\":{\"value\":\"original\"}}"},
        {"id":"failure","type":"mapping","mapConfig":"{\"value\":{\"requestContextPath\":\"missing\"}}"},
        {"id":"unreachable","type":"mapping","mapConfig":"{\"value\":{\"value\":\"wrong\"}}"}
    ]);
    let (db, storage, definition) = try_fixture(
        id, workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph), run_id,
    ).await?;
    let run = MountedRun {
        pool: &storage.pool, workflow_id: id, workflow: &definition,
        run_id, project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services { storage: &storage, extensions: &extensions, headers: &headers };
    let result = checked(start(&services, run, &json!({"inputData":{},"requestContext":{}}), false)
        .await).await?;
    assert_eq!(result["status"], "failed");
    let failure = &result["steps"]["failure"];
    assert_eq!(failure["status"], "failed");
    assert_eq!(failure["input"], json!({"value":"original"}));
    assert!(failure["error"]["message"].as_str().is_some_and(|message| message.contains("is missing from request context")));
    let started = failure["startedAt"].as_i64().ok_or_else(|| anyhow::anyhow!("started timestamp"))?;
    let ended = failure["endedAt"].as_i64().ok_or_else(|| anyhow::anyhow!("ended timestamp"))?;
    assert!(ended >= started);
    assert!(result["steps"].get("unreachable").is_none());
    drop(db);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn native_start_rejects_a_missing_project_scope() -> anyhow::Result<()> {
    let id = "native-missing-project";
    let run_id = "native-missing-project-run";
    let graph = json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"done\"}}" }]);
    let (db, storage, definition) = fixture_definition(
        id,
        workflow(id, json!({"scarlettEngine":"scarlett-v1"}), graph),
    )
    .await?;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: None,
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    assert!(
        start(&services, run, &json!({"inputData":{}}), false)
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(count, 0);
    drop(db);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn unmarked_workflow_requires_a_pinned_run_and_journals_the_result() -> anyhow::Result<()> {
    let id = "unmarked-dynamic-integration";
    let run_id = "pinned-run";
    let graph = json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"pinned\"}}" }]);
    let (db, storage, definition) = try_fixture(id, workflow(id, json!({}), graph), run_id).await?;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    let result = checked(start(&services, run, &json!({"inputData":{}}), false)
        .await).await?;
    assert_eq!(result["result"], json!({"value":"pinned"}));
    let digest = engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let records = journal::read(
        &storage.pool,
        journal::RunKey {
            workflow: id,
            run: run_id,
            digest: &digest,
        },
    )
    .await?;
    let replayed = replay::inspect(&records).map_err(anyhow::Error::msg)?;
    assert_eq!(replayed["status"], "success");
    assert_eq!(replayed["result"], result["result"]);
    let other = MountedRun {
        run_id: "missing-pin",
        ..run
    };
    super::super::persist_prepared_run(other, None)
        .await?;
    sqlx::query("UPDATE public.scarlett_workflow_runs SET header = header - 'scarlettEngine' - 'scarlettDigest' WHERE run_id=$1")
        .bind(other.run_id).execute(&storage.pool).await?;
    let rejected = rejected(start(&services, other, &json!({}), true)
        .await, "unpinned")?;
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    let stored: String =
        sqlx::query_scalar("SELECT status FROM public.scarlett_workflow_runs WHERE run_id=$1")
            .bind(other.run_id)
            .fetch_one(&storage.pool)
            .await?;
    assert_eq!(stored, "pending");
    assert!(
        journal::read(
            &storage.pool,
            journal::RunKey {
                workflow: id,
                run: other.run_id,
                digest: &digest
            }
        )
        .await?
        .is_empty()
    );
    drop(db);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn malformed_engine_is_rejected_before_run() -> anyhow::Result<()> {
    let definition = workflow(
        "malformed-engine",
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"bad", "type":"unsupported" }]),
    );
    let error = failure(scarlett_core::workflows::engine::admit(&definition), "malformed engine")?;
    assert!(!error.is_empty());
    let (db, storage, definition) = fixture_definition("malformed-engine", definition).await?;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: "malformed-engine",
        workflow: &definition,
        run_id: "malformed-run",
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    assert!(
        start(&services, run, &json!({"inputData":{}}), false)
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind("malformed-engine")
    .bind("malformed-run")
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(count, 0);
    drop(db);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn failure_input_and_unknown_capability_are_rejected() -> anyhow::Result<()> {
    let definition = workflow(
        "invalid-engine",
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"bad", "type":"agent" }]),
    );
    assert!(scarlett_core::workflows::engine::admit(&definition).is_err());
    let unknown = workflow(
        "unknown-engine",
        json!({"scarlettEngine":"native-v2"}),
        json!([]),
    );
    assert!(scarlett_core::workflows::engine::admit(&unknown).is_err());
    Ok(())
}

#[tokio::test]
#[ignore]
async fn pinned_definition_change_keeps_pending_run() -> anyhow::Result<()> {
    let id = "pinned-definition-integration";
    let run_id = "pinned-run";
    let original = workflow(
        id,
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"one\"}}" }]),
    );
    let (db, storage, _definition) = try_fixture(id, original, run_id).await?;
    let changed = workflow(
        id,
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"two\"}}" }]),
    );
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &changed,
        run_id,
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    assert!(
        start(&services, run, &json!({"inputData":{}}), true)
            .await
            .is_err()
    );
    let status: String = sqlx::query_scalar(
        "SELECT status FROM public.scarlett_workflow_runs WHERE workflow_name=$1 AND run_id=$2",
    )
    .bind(id)
    .bind(run_id)
    .fetch_one(&storage.pool)
    .await?;
    assert_eq!(status, "pending");
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_workflow_engine_events WHERE workflow_name=$1 AND run_id=$2").bind(id).bind(run_id).fetch_one(&storage.pool).await?;
    assert_eq!(count, 0);
    drop(db);
    Ok(())
}

#[tokio::test]
#[ignore]
async fn output_schema_mismatch_persists_failed_result_and_journal() -> anyhow::Result<()> {
    let id = "output-schema-integration";
    let run_id = "output-schema-run";
    let mut definition = workflow(
        id,
        json!({"scarlettEngine":"scarlett-v1"}),
        json!([{ "id":"result", "type":"mapping", "mapConfig":"{\"value\":{\"value\":\"object\"}}" }]),
    );
    definition["outputSchema"] = json!({"type":"string"});
    let (db, storage, definition) = try_fixture(id, definition, run_id).await?;
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id: id,
        workflow: &definition,
        run_id,
        project_id: Some(PROJECT),
    };
    let headers = HeaderMap::new();
    let extensions = axum::http::Extensions::new();
    let services = Services {
        storage: &storage,
        extensions: &extensions,
        headers: &headers,
    };
    let result = checked(start(&services, run, &json!({"inputData":{}}), false)
        .await).await?;
    assert_eq!(result["status"], "failed");
    assert!(result["error"]["message"].as_str().is_some());
    let digest = scarlett_core::workflows::engine::fingerprint(&definition).map_err(anyhow::Error::msg)?;
    let records = journal::read(
        &storage.pool,
        journal::RunKey {
            workflow: id,
            run: run_id,
            digest: &digest,
        },
    )
    .await?;
    let inspected = replay::inspect(&records).map_err(anyhow::Error::msg)?;
    assert_eq!(inspected["status"], "failed");
    assert!(inspected["error"].is_object());
    drop(db);
    Ok(())
}


pub(super) async fn fixture(id: &str, definition: Value, run: &str) -> (ReplayDb, ProjectReads, Value) {
    match try_fixture(id, definition, run).await {
        Ok(fixture) => fixture,
        Err(error) => std::panic::resume_unwind(Box::new(format!("workflow fixture failed: {error:#}"))),
    }
}

pub(super) async fn checked<T>(result: Result<T, Response>) -> anyhow::Result<T> {
    match result {
        Ok(value) => Ok(value),
        Err(response) => {
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 64 * 1024).await?;
            anyhow::bail!("workflow response {status}: {}", String::from_utf8_lossy(&body));
        }
    }
}

fn rejected(result: Result<Value, Response>, context: &str) -> anyhow::Result<Response> {
    match result {
        Err(response) => Ok(response),
        Ok(value) => anyhow::bail!("expected {context} to be rejected, got {value}"),
    }
}

pub(super) fn failure<T: std::fmt::Debug, E>(result: Result<T, E>, context: &str) -> anyhow::Result<E> {
    match result {
        Err(error) => Ok(error),
        Ok(value) => anyhow::bail!("expected {context} to fail, got {value:?}"),
    }
}
