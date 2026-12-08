use factory_processors::process_input::{ProcessInputError, process_input};
use factory_processors::task_state::{
    DeltaOp, Task, TaskSignal, TaskSignalInput, TaskStatus, compute_signal, diff_tasks,
    effective_prior_tasks,
};
use serde_json::{Value, json};

const FIXTURE: &str = include_str!("fixtures/task-state-missing-list.json");

fn task(id: &str, content: &str, status: TaskStatus) -> Task {
    Task {
        id: id.to_owned(),
        content: content.to_owned(),
        status,
        active_form: format!("doing {content}"),
    }
}

#[test]
fn input_phase_matches_oracle_output_byte_for_byte() -> Result<(), String> {
    let input = json!({"phase": "input", "messages": [], "systemMessages": [], "state": {}});
    let output = process_input(&input).map_err(|error| format!("{error:?}"))?;
    let expected: Value = serde_json::from_str(FIXTURE).map_err(|error| error.to_string())?;
    assert_eq!(output.to_string(), expected.to_string());
    Ok(())
}

#[test]
fn input_phase_fails_closed_on_non_empty_messages() {
    let input = json!({"phase": "input", "messages": [{"role": "user"}], "systemMessages": []});
    assert_eq!(
        process_input(&input),
        Err(ProcessInputError::NonEmptyMessages)
    );
}

#[test]
fn first_turn_without_base_emits_snapshot_with_rendered_list() -> Result<(), String> {
    let current = [task("a", "Write tests", TaskStatus::InProgress)];
    let signal = compute_signal(&TaskSignalInput {
        prior_tasks: &[],
        carried: Some(&current),
        stored: None,
        has_base: false,
        deltas_since_snapshot: 0,
    });
    let Some(TaskSignal::Snapshot { contents, .. }) = signal else {
        return Err(format!("expected snapshot, got {signal:?}"));
    };
    assert_eq!(contents, "\n  \u{25B8} [in_progress] {id: a} Write tests\n");
    Ok(())
}

#[test]
fn unchanged_list_with_base_emits_nothing() {
    let tasks = [task("a", "Write tests", TaskStatus::Pending)];
    let signal = compute_signal(&TaskSignalInput {
        prior_tasks: &tasks,
        carried: Some(&tasks),
        stored: None,
        has_base: true,
        deltas_since_snapshot: 0,
    });
    assert_eq!(signal, None);
}

#[test]
fn status_change_with_base_emits_delta_update() -> Result<(), String> {
    let before = [task("a", "Write tests", TaskStatus::Pending)];
    let after = [task("a", "Write tests", TaskStatus::Completed)];
    let signal = compute_signal(&TaskSignalInput {
        prior_tasks: &before,
        carried: Some(&after),
        stored: None,
        has_base: true,
        deltas_since_snapshot: 0,
    });
    let Some(TaskSignal::Delta { contents, ops, .. }) = signal else {
        return Err(format!("expected delta, got {signal:?}"));
    };
    assert_eq!(contents, "\n  \u{2713} {id: a} [completed] Write tests\n");
    assert_eq!(ops.len(), 1);
    Ok(())
}

#[test]
fn tenth_delta_forces_a_fresh_snapshot() {
    let before = [task("a", "Write tests", TaskStatus::Pending)];
    let after = [task("a", "Write tests", TaskStatus::Completed)];
    let signal = compute_signal(&TaskSignalInput {
        prior_tasks: &before,
        carried: Some(&after),
        stored: None,
        has_base: true,
        deltas_since_snapshot: 10,
    });
    assert!(matches!(signal, Some(TaskSignal::Snapshot { .. })));
}

#[test]
fn diff_reports_removal_of_missing_task() {
    let before = [task("a", "Write tests", TaskStatus::Pending)];
    let ops = diff_tasks(&before, &[]);
    assert_eq!(ops, vec![DeltaOp::Remove("a".to_owned())]);
}

#[test]
fn cache_key_counts_utf16_units_not_bytes() {
    // U+1F600 is 2 UTF-16 units and 4 UTF-8 bytes; the fingerprint length must be 2.
    let emoji = [task("a", "\u{1F600}", TaskStatus::Pending)];
    let key = factory_processors::task_state::cache_key(&emoji);
    assert_eq!(key, "tasks:1:a7:pending2:\u{1F600}8:doing \u{1F600}");
}

#[test]
fn effective_prior_applies_deltas_in_order() {
    let snapshot = [task("a", "one", TaskStatus::Pending)];
    let deltas = vec![
        vec![DeltaOp::Add(task("b", "two", TaskStatus::Pending))],
        vec![DeltaOp::Remove("a".to_owned())],
    ];
    let prior = effective_prior_tasks(&snapshot, &deltas);
    assert_eq!(prior, vec![task("b", "two", TaskStatus::Pending)]);
}
