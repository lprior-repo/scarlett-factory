use std::cell::Cell;
use std::error::Error;

use mastra_contracts::factory_board_run::RunState;
use mastra_pg::{
    factory_board_workflow::{FactoryBoardWorkflow, FactoryBoardWorkflowError},
    workflow_owner_leases::claim_run_ownership,
    workflow_schema::initialize_public_workflow_schema,
    workflow_write_fence::RunWriteFence,
};
use serde::Deserialize;
use serde_json::{Value, json};

mod support;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    run_id: String,
    initial_input: RunState,
    unregistered_input: String,
    registered_inputs: Vec<Registration>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Registration {
    input_id: String,
    next_state: RunState,
}

const NOW_MS: u64 = 1_800_000_000_000;

fn normalize(mut value: Value, time_paths: &[&str]) -> Value {
    for path in time_paths {
        if let Some(time) = value.pointer_mut(path) {
            assert!(time.is_u64(), "{path}");
            *time = "<time>".into();
        }
    }
    value
}

async fn capture(
    workflow: &FactoryBoardWorkflow<'_>,
    item: &str,
    result: Value,
    applied_at: Option<u64>,
) -> Result<Value, Box<dyn Error>> {
    let snapshot = workflow
        .load(item)
        .await?
        .ok_or("board state did not persist")?;
    if let Some(applied_at) = applied_at {
        for phase in [&result["steps"]["phase"], &snapshot["context"]["phase"]] {
            assert!(
                phase["resumedAt"]
                    .as_u64()
                    .is_some_and(|time| time < applied_at),
                "the suspended iteration resumed before applying input"
            );
            assert!(
                phase["startedAt"]
                    .as_u64()
                    .is_some_and(|time| applied_at < time),
                "the next iteration started after applying input"
            );
        }
    }
    Ok(json!({
        "result": normalize(result, &["/steps/phase/startedAt", "/steps/phase/resumedAt", "/steps/phase/suspendedAt"]),
        "snapshot": normalize(snapshot, &["/timestamp", "/context/phase/startedAt", "/context/phase/resumedAt", "/context/phase/suspendedAt"]),
    }))
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn board_loop_replays_original_suspension_and_resumes_after_reloading_state()
-> Result<(), Box<dyn Error>> {
    // Given the same inputs as the shipped Factory workflow, and an empty PostgreSQL store.
    let fixture: Fixture = serde_json::from_str(include_str!(
        "../../parity/factory-board-workflow-fixture.json"
    ))?;
    let mut expected = include_str!("../../parity/factory-board-workflow-original.jsonl")
        .lines()
        .map(serde_json::from_str::<Value>);
    let item = fixture
        .run_id
        .strip_prefix("factory-board:")
        .ok_or("invalid fixture ID")?;
    let pool = support::pool().await?;
    initialize_public_workflow_schema(&pool).await?;
    let workflow = FactoryBoardWorkflow::new(&pool);
    let time = Cell::new(NOW_MS);
    let clock = || {
        let now = time.get();
        time.set(now + 1);
        now
    };
    let started = workflow
        .start_if_missing(item, "first-board-drive", &fixture.initial_input, clock)
        .await?;
    assert_eq!(
        capture(&workflow, item, started, None).await?,
        expected.next().ok_or("missing start receipt")??
    );

    // When one unregistered input and two registered inputs are resumed from durable state.
    let mut calls = Vec::new();
    for (input, next) in std::iter::once((fixture.unregistered_input, None)).chain(
        fixture
            .registered_inputs
            .into_iter()
            .map(|entry| (entry.input_id, Some(entry.next_state))),
    ) {
        let mut applied_at = None;
        let result = FactoryBoardWorkflow::new(&pool).resume(item, &input, &input, clock, async |id, work_item_id, current_state, _| {
            calls.push(json!({"inputId": id, "workItemId": work_item_id, "currentState": current_state}));
            applied_at = Some(clock());
            Ok(next)
        }).await?;
        assert_eq!(
            capture(
                &workflow,
                item,
                result,
                Some(applied_at.ok_or("input was not applied")?)
            )
            .await?,
            expected.next().ok_or("missing resume receipt")??
        );
    }
    // Then the card's run has the original callback arguments and leaves no snapshot after deletion.
    workflow.delete(item, "delete-board-drive").await?;
    assert_eq!(
        json!({"calls": calls,"deleted": workflow.load(item).await?.is_none()}),
        expected.next().ok_or("missing deletion receipt")??
    );
    assert!(expected.next().is_none());
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable local PostgreSQL"]
async fn board_input_does_not_apply_to_a_missing_run_or_while_another_driver_is_live()
-> Result<(), Box<dyn Error>> {
    let pool = support::pool().await?;
    initialize_public_workflow_schema(&pool).await?;
    let workflow = FactoryBoardWorkflow::new(&pool);
    let item = "board-run-contended";
    let _ = claim_run_ownership(
        &pool,
        "factory-board:board-run-contended",
        "board-input-cleanup",
        0,
        true,
        None,
    )
    .await;
    let _ = workflow.delete(item, "board-input-cleanup").await;
    let clock = || NOW_MS;
    let invoked = std::cell::Cell::new(false);
    let apply = async |_: &str, _: &str, _: &RunState, _: RunWriteFence<'_>| {
        invoked.set(true);
        Ok(None)
    };
    let missing = workflow
        .resume(item, "missing", "fixture", clock, apply)
        .await;
    assert!(matches!(
        missing,
        Err(FactoryBoardWorkflowError::NotSuspended)
    ));
    let input = RunState::default();
    workflow
        .start_if_missing(item, "first", &input, clock)
        .await?;
    let duplicate = workflow
        .start_if_missing(item, "duplicate", &input, clock)
        .await;
    assert!(matches!(
        duplicate,
        Err(FactoryBoardWorkflowError::AlreadyExists)
    ));
    assert!(
        claim_run_ownership(
            &pool,
            "factory-board:board-run-contended",
            "live",
            60_000,
            false,
            None
        )
        .await?
        .acquired
    );
    let refused = workflow
        .resume(item, "other", "fixture", clock, apply)
        .await;
    assert!(matches!(refused, Err(FactoryBoardWorkflowError::Contended)));
    assert!(matches!(
        workflow.delete(item, "delete").await,
        Err(FactoryBoardWorkflowError::Contended)
    ));
    assert!(!invoked.get());
    let stored = workflow
        .load(item)
        .await?
        .ok_or("contended run unexpectedly removed")?;
    assert_eq!(
        stored.pointer("/context/phase/metadata/iterationCount"),
        Some(&json!(1))
    );
    Ok(())
}
