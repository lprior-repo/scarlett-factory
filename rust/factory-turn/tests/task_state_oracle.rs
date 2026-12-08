//! The task-state signal matches the shipped original's `TaskStateProcessor`
//! for the recorded cases: snapshot without a base, delta update, delta
//! add/remove, unchanged (no signal), empty (no signal), the delta cap, and
//! UTF-16 length-prefixed cache keys with a closing tag in the content.

use std::error::Error;

use factory_turn::state_signal::{StateSignal, signal_to_xml};
use factory_turn::task_state::{
    SignalMode, Task, TaskOp, TaskSignalInput, compute_task_signal, stable_tasks_cache_key,
};

fn task(id: &str, content: &str, status: &str, active_form: &str) -> Task {
    Task {
        id: id.to_owned(),
        content: content.to_owned(),
        status: status.to_owned(),
        active_form: active_form.to_owned(),
    }
}

#[test]
fn snapshot_without_base_lists_every_task() -> Result<(), Box<dyn Error>> {
    let carried = [
        task("a", "Write tests", "in_progress", "Writing tests"),
        task("b", "Ship", "pending", "Shipping"),
    ];
    let signal = compute_task_signal(&TaskSignalInput {
        last_snapshot: None,
        deltas_since_snapshot: &[],
        carried: Some(&carried),
        stored: None,
        has_snapshot: false,
    })
    .ok_or("expected a signal")?;
    assert_eq!(signal.mode, SignalMode::Snapshot);
    assert_eq!(
        signal.cache_key,
        "tasks:1:a11:in_progress11:Write tests13:Writing tests|1:b7:pending4:Ship8:Shipping"
    );
    assert_eq!(signal.signal.tag_name, "current-task-list");
    assert_eq!(
        signal.signal.attributes.get("count").map(String::as_str),
        Some("2")
    );
    assert_eq!(
        signal.signal.contents,
        "\n  \u{25B8} [in_progress] {id: a} Write tests\n  \u{25CB} [pending] {id: b} Ship\n"
    );
    Ok(())
}

#[test]
fn status_change_is_a_delta_update() -> Result<(), Box<dyn Error>> {
    let prior = [task("a", "Write tests", "pending", "Writing tests")];
    let carried = [task("a", "Write tests", "completed", "Writing tests")];
    let signal = compute_task_signal(&TaskSignalInput {
        last_snapshot: Some(&prior),
        deltas_since_snapshot: &[],
        carried: Some(&carried),
        stored: None,
        has_snapshot: true,
    })
    .ok_or("expected a signal")?;
    assert_eq!(signal.mode, SignalMode::Delta);
    assert_eq!(
        signal.cache_key,
        "tasks:1:a9:completed11:Write tests13:Writing tests"
    );
    assert_eq!(signal.signal.tag_name, "task-list-update");
    assert_eq!(
        signal.signal.attributes.get("changes").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        signal.signal.contents,
        "\n  \u{2713} {id: a} [completed] Write tests\n"
    );
    assert_eq!(
        signal.ops,
        vec![TaskOp::Update(task(
            "a",
            "Write tests",
            "completed",
            "Writing tests"
        ))]
    );
    Ok(())
}

#[test]
fn additions_and_removals_render_as_delta_lines() -> Result<(), Box<dyn Error>> {
    let prior = [
        task("a", "Write tests", "pending", "Writing tests"),
        task("z", "Old", "pending", "Old"),
    ];
    let carried = [
        task("a", "Write tests", "pending", "Writing tests"),
        task("c", "New", "in_progress", "Newing"),
    ];
    let signal = compute_task_signal(&TaskSignalInput {
        last_snapshot: Some(&prior),
        deltas_since_snapshot: &[],
        carried: Some(&carried),
        stored: None,
        has_snapshot: true,
    })
    .ok_or("expected a signal")?;
    assert_eq!(
        signal.cache_key,
        "tasks:1:a7:pending11:Write tests13:Writing tests|1:c11:in_progress3:New6:Newing"
    );
    assert_eq!(
        signal.signal.attributes.get("changes").map(String::as_str),
        Some("2")
    );
    assert_eq!(
        signal.signal.contents,
        "\n  + {id: c} [in_progress] New\n  \u{2212} removed {id: z}\n"
    );
    Ok(())
}

#[test]
fn unchanged_list_publishes_nothing() {
    let prior = [task("a", "X", "pending", "X")];
    let signal = compute_task_signal(&TaskSignalInput {
        last_snapshot: Some(&prior),
        deltas_since_snapshot: &[],
        carried: Some(&prior),
        stored: None,
        has_snapshot: true,
    });
    assert_eq!(signal, None);
}

#[test]
fn empty_list_without_base_publishes_nothing() {
    let signal = compute_task_signal(&TaskSignalInput {
        last_snapshot: None,
        deltas_since_snapshot: &[],
        carried: Some(&[]),
        stored: None,
        has_snapshot: false,
    });
    assert_eq!(signal, None);
}

#[test]
fn tenth_delta_forces_a_snapshot() -> Result<(), Box<dyn Error>> {
    let prior = [task("a", "X", "pending", "X")];
    let carried = [task("a", "Y", "pending", "X")];
    let deltas: Vec<Vec<TaskOp>> = vec![Vec::new(); 10];
    let signal = compute_task_signal(&TaskSignalInput {
        last_snapshot: Some(&prior),
        deltas_since_snapshot: &deltas,
        carried: Some(&carried),
        stored: None,
        has_snapshot: true,
    })
    .ok_or("expected a signal")?;
    assert_eq!(signal.mode, SignalMode::Snapshot);
    assert_eq!(signal.cache_key, "tasks:1:a7:pending1:Y1:X");
    assert_eq!(signal.signal.contents, "\n  \u{25CB} [pending] {id: a} Y\n");
    Ok(())
}

#[test]
fn cache_key_counts_utf16_units_and_keeps_closing_tag_text() {
    let carried = [task(
        "\u{e9}",
        "na\u{ef}ve \u{1F600} </current-task-list>",
        "completed",
        "x",
    )];
    assert_eq!(
        stable_tasks_cache_key(&carried),
        "tasks:1:\u{e9}9:completed29:na\u{ef}ve \u{1F600} </current-task-list>1:x"
    );
}

#[test]
fn xml_escapes_a_closing_tag_in_the_body() -> Result<(), Box<dyn Error>> {
    let signal = StateSignal {
        tag_name: "current-task-list".to_owned(),
        attributes: [("count".to_owned(), "1".to_owned())].into_iter().collect(),
        contents: "a </CURRENT-TASK-LIST > b".to_owned(),
    };
    assert_eq!(
        signal_to_xml(&signal)?,
        "<current-task-list count=\"1\">a &lt;/CURRENT-TASK-LIST &gt; b</current-task-list>"
    );
    Ok(())
}
