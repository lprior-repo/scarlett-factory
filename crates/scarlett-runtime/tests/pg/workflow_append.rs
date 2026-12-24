use std::{error::Error, io, sync::LazyLock};

use scarlett_runtime::pg::{
    workflow_append::{
        AppendHeader, WorkflowAppendError, WorkflowAppendRequest, append_workflow_run_entries,
    },
    workflow_full_run::{SuccessfulSteps, load_workflow_run},
    workflow_header_status::load_workflow_run_header,
    workflow_lifecycle::{WorkflowRunResourceScope, delete_v2_workflow_run},
    workflow_step_reads::load_workflow_run_steps,
};
use serde_json::{Map, Value, json};

#[path = "support/mod.rs"]
mod support;

const WORKFLOW: &str = "append-test";
static EMPTY: LazyLock<Map<String, Value>> = LazyLock::new(Map::new);

fn append(run_id: &str) -> WorkflowAppendRequest<'_> {
    WorkflowAppendRequest {
        workflow_name: WORKFLOW,
        run_id,
        header: None,
        steps: &EMPTY,
        step_patches: &EMPTY,
        state: None,
        state_patch: None,
        request_context: None,
        start_state_seq: None,
        expected_status: None,
        fence: None,
    }
}

fn map(value: Value) -> Result<Map<String, Value>, io::Error> {
    if let Value::Object(value) = value {
        return Ok(value);
    }
    Err(io::Error::other("object fixture required"))
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn ordered_appends_keep_the_first_step_slot_and_apply_guards() -> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let run_id = "append-order";
    let _ =
        delete_v2_workflow_run(&pool, WORKFLOW, run_id, WorkflowRunResourceScope::Unscoped).await;
    let header = map(json!({"status":"running","requestContext":{"keep":true,"overwrite":"old"}}))?;
    let steps =
        map(json!({"alpha":{"status":"success","output":"old"},"beta":{"status":"failed"}}))?;
    let wrong_status = ["paused".to_owned()];
    let initial_state = json!({"counter":1,"carry":"x".repeat(128)});
    assert!(
        append_workflow_run_entries(&pool, append(run_id))
            .await?
            .is_none()
    );
    let first = append_workflow_run_entries(
        &pool,
        WorkflowAppendRequest {
            header: Some(AppendHeader {
                header: &header,
                resource_id: Some("owner-resource"),
                thread_id: Some("original-thread"),
            }),
            steps: &steps,
            state: Some(&initial_state),
            expected_status: Some(&wrong_status),
            ..append(run_id)
        },
    )
    .await?
    .ok_or("guard should not prevent inserting a new run")?;
    assert_eq!(first.last_seq, 3);

    let empty_header = AppendHeader {
        header: &header,
        resource_id: None,
        thread_id: None,
    };
    for supplied_header in [None, Some(empty_header)] {
        assert!(
            append_workflow_run_entries(
                &pool,
                WorkflowAppendRequest {
                    header: supplied_header,
                    steps: &steps,
                    expected_status: Some(&wrong_status),
                    ..append(run_id)
                }
            )
            .await?
            .is_none()
        );
    }
    let step_patches = map(json!({"alpha":[{"op":"set","path":["output"],"value":"patched"}]}))?;
    let context = map(json!({"overwrite":"new","extra":null}))?;
    let state_patch = json!([{"op":"set","path":["counter"],"value":2}]);
    let patched = append_workflow_run_entries(
        &pool,
        WorkflowAppendRequest {
            step_patches: &step_patches,
            state_patch: Some(&state_patch),
            request_context: Some(&context),
            ..append(run_id)
        },
    )
    .await?
    .ok_or("expected a headerless append")?;
    assert_eq!(patched.last_seq, 5);
    assert_eq!(patched.run_token, first.run_token);
    let step_ids = ["alpha".to_owned()];
    assert_eq!(
        load_workflow_run_steps(&pool, WORKFLOW, run_id, &step_ids, Some(5), None, None).await?,
        Some(json!({"alpha":{"status":"success","output":"patched"}}))
    );

    let replacements =
        map(json!({"alpha":{"status":"success","output":"a\u{0}b","raw":"\\u0000"},"gamma":null}))?;
    let final_write = append_workflow_run_entries(
        &pool,
        WorkflowAppendRequest {
            steps: &replacements,
            start_state_seq: Some(5),
            ..append(run_id)
        },
    )
    .await?
    .ok_or("expected replacement append")?;
    assert_eq!(final_write.last_seq, 7);
    assert_eq!(
        load_workflow_run_steps(&pool, WORKFLOW, run_id, &step_ids, Some(5), None, None).await?,
        Some(json!({}))
    );
    let full = load_workflow_run(&pool, WORKFLOW, run_id, SuccessfulSteps::Full)
        .await?
        .ok_or("expected full run")?;
    assert_eq!(
        full["header"]["requestContext"],
        json!({"keep":true,"overwrite":"new","extra":null})
    );
    assert_eq!(full["state"], json!({"counter":2,"carry":"x".repeat(128)}));
    assert_eq!(full["startStateSeq"], json!(5));
    let items = full["steps"].as_object().ok_or("expected steps object")?;
    assert_eq!(
        items.keys().map(String::as_str).collect::<Vec<_>>(),
        ["alpha", "beta", "gamma"]
    );
    assert_eq!(
        items["alpha"],
        json!({"status":"success","output":"ab","raw":"\\u0000"})
    );
    assert_eq!(items["gamma"], Value::Null);

    let colliding_fields = map(json!({"alpha":{"k":1,"k\u{0}":2}}))?;
    let attempted = append_workflow_run_entries(
        &pool,
        WorkflowAppendRequest {
            steps: &colliding_fields,
            ..append(run_id)
        },
    )
    .await;
    assert!(matches!(attempted, Err(WorkflowAppendError::Json(_))));
    assert_eq!(
        load_workflow_run(&pool, WORKFLOW, run_id, SuccessfulSteps::Full).await?,
        Some(full)
    );

    let updated = append_workflow_run_entries(
        &pool,
        WorkflowAppendRequest {
            header: Some(empty_header),
            ..append(run_id)
        },
    )
    .await?
    .ok_or("expected a header-only append")?;
    assert_eq!(updated, final_write);
    let updated = load_workflow_run_header(&pool, WORKFLOW, run_id)
        .await?
        .ok_or("expected header")?;
    assert_eq!(updated["resourceId"], json!("owner-resource"));
    assert_eq!(updated["header"], Value::Object(header));

    let thread_id: Option<String> = sqlx::query_scalar(
        r#"SELECT "threadId" FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2"#,
    )
    .bind(WORKFLOW)
    .bind(run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(thread_id.as_deref(), Some("original-thread"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn headerless_compaction_keeps_the_append_sequence_in_the_return_value()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    let run_id = "append-compaction";
    let _ =
        delete_v2_workflow_run(&pool, WORKFLOW, run_id, WorkflowRunResourceScope::Unscoped).await;
    let header = map(json!({"status":"running"}))?;
    let first = append_workflow_run_entries(
        &pool,
        WorkflowAppendRequest {
            header: Some(AppendHeader {
                header: &header,
                resource_id: None,
                thread_id: None,
            }),
            state: Some(&json!({"a":1})),
            ..append(run_id)
        },
    )
    .await?
    .ok_or("expected creation")?;
    assert_eq!(first.last_seq, 1);
    let patch = json!([{"op":"set","path":["a"],"value":2}]);
    let receipt = append_workflow_run_entries(
        &pool,
        WorkflowAppendRequest {
            state_patch: Some(&patch),
            ..append(run_id)
        },
    )
    .await?
    .ok_or("expected append")?;
    assert_eq!(receipt.last_seq, 2);
    assert_eq!(receipt.run_token, first.run_token);
    let full = load_workflow_run(&pool, WORKFLOW, run_id, SuccessfulSteps::Full)
        .await?
        .ok_or("expected full run")?;
    assert_eq!(full["lastSeq"], json!(3));
    assert_eq!(full["stateSeq"], json!(3));
    assert_eq!(full["statePatchCount"], json!(0));
    assert_eq!(full["state"], json!({"a":2}));
    Ok(())
}
