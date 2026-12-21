#[path = "support/mod.rs"]
mod support;

use scarlett_runtime::pg::scarlett_memory::{
    NewMessage, Order, append_turn, ensure_thread, list_messages, save_messages,
};
use scarlett_runtime::turn::task_state::{
    SignalMode, Task, TaskOp, TaskSignal, TaskSignalInput, compute_task_signal,
};
use serde_json::{Value, json};

#[tokio::test]
async fn signal_round_trips_with_the_original_task_type() -> Result<(), Box<dyn std::error::Error>>
{
    support::with_scratch_database(
        include_str!("fixtures/memory_threads_ddl.sql"),
        |pool| async move {
            let mut expected: Value =
                serde_json::from_str(include_str!("fixtures/task_signal.json"))?;
            let thread_id = "stream-task-flow-openai";
            let resource_id = "local";
            assert!(ensure_thread(&pool, thread_id, resource_id).await?);
            let timestamp = "2026-01-01T00:00:00.000Z";
            expected["createdAt"] = timestamp.into();
            save_messages(
                &pool,
                &[NewMessage {
                    id: "<uuid>",
                    thread_id,
                    resource_id,
                    role: "signal",
                    content: &expected["content"].to_string(),
                    created_at: Some(timestamp),
                }],
            )
            .await?;
            assert_eq!(
                list_messages(&pool, thread_id, resource_id, 0, 10, Order::Asc).await?,
                vec![expected]
            );
            Ok(())
        },
    )
    .await
}

fn task_value(task: &Task) -> Value {
    json!({
        "id": task.id,
        "content": task.content,
        "status": task.status,
        "activeForm": task.active_form,
    })
}

fn operation_value(operation: &TaskOp) -> Value {
    match operation {
        TaskOp::Add(task) => json!({"op":"add", "task":task_value(task)}),
        TaskOp::Update(task) => json!({"op":"update", "task":task_value(task)}),
        TaskOp::Remove(id) => json!({"op":"remove", "id":id}),
    }
}

fn task_signal_content(
    id: &str,
    accepted_at: &str,
    created_at: i64,
    thread_id: &str,
    version: u64,
    signal: &TaskSignal,
) -> String {
    let (mode, attributes) = match signal.mode {
        SignalMode::Snapshot => ("snapshot", json!({"count": signal.tasks.len()})),
        SignalMode::Delta => ("delta", json!({"changes": signal.ops.len()})),
    };
    let mut stored_signal = json!({
        "id": id,
        "type": "state",
        "tagName": signal.signal.tag_name,
        "createdAt": created_at,
        "acceptedAt": accepted_at,
        "attributes": attributes,
        "metadata": {
            "value": {"tasks": signal.tasks.iter().map(task_value).collect::<Vec<_>>()},
            "state": {
                "id": "tasks",
                "cacheKey": signal.cache_key,
                "mode": mode,
                "threadId": thread_id,
                "version": version,
            }
        }
    });
    if signal.mode == SignalMode::Delta {
        stored_signal["metadata"]["delta"] = json!({
            "ops": signal.ops.iter().map(operation_value).collect::<Vec<_>>()
        });
    }
    json!({
        "format": 2,
        "metadata": {"signal": stored_signal},
        "parts": [{"type":"text", "text":signal.signal.contents, "createdAt":created_at}]
    })
    .to_string()
}

#[tokio::test]
async fn memory_backed_task_signals_round_trip_snapshot_and_delta()
-> Result<(), Box<dyn std::error::Error>> {
    support::with_scratch_database(
        include_str!("fixtures/memory_threads_ddl.sql"),
        |pool| async move {
            let thread_id = "stream-task-flow-openai";
            let resource_id = "local";
            assert!(ensure_thread(&pool, thread_id, resource_id).await?);

            let pending = Task {
                id: "task_fix_bug".to_owned(),
                content: "Fix bug".to_owned(),
                status: "pending".to_owned(),
                active_form: "Fixing bug".to_owned(),
            };
            let completed = Task {
                status: "completed".to_owned(),
                ..pending.clone()
            };
            let initial = compute_task_signal(&TaskSignalInput {
                last_snapshot: None,
                deltas_since_snapshot: &[],
                carried: Some(std::slice::from_ref(&pending)),
                stored: None,
                has_snapshot: false,
            })
            .ok_or("expected initial snapshot")?;
            assert_eq!(initial.mode, SignalMode::Snapshot);
            assert_eq!(initial.signal.tag_name, "current-task-list");
            assert_eq!(
                initial.signal.contents,
                "\n  ○ [pending] {id: task_fix_bug} Fix bug\n"
            );
            let updated = compute_task_signal(&TaskSignalInput {
                last_snapshot: Some(std::slice::from_ref(&pending)),
                deltas_since_snapshot: &[],
                carried: Some(std::slice::from_ref(&completed)),
                stored: None,
                has_snapshot: true,
            })
            .ok_or("expected task update")?;
            assert_eq!(updated.mode, SignalMode::Delta);
            assert_eq!(updated.signal.tag_name, "task-list-update");
            assert_eq!(
                updated.signal.contents,
                "\n  ✓ {id: task_fix_bug} [completed] Fix bug\n"
            );
            assert_eq!(updated.ops, vec![TaskOp::Update(completed.clone())]);

            let snapshot_at = "2026-01-01T00:00:00.000Z";
            let delta_at = "2026-01-01T00:00:00.001Z";
            let snapshot_content = task_signal_content(
                "task-snapshot",
                snapshot_at,
                1_767_225_600_000,
                thread_id,
                1,
                &initial,
            );
            let delta_content = task_signal_content(
                "task-delta",
                delta_at,
                1_767_225_600_001,
                thread_id,
                2,
                &updated,
            );
            append_turn(
                &pool,
                &[
                    NewMessage {
                        id: "task-snapshot",
                        thread_id,
                        resource_id,
                        role: "signal",
                        content: &snapshot_content,
                        created_at: Some(snapshot_at),
                    },
                    NewMessage {
                        id: "task-delta",
                        thread_id,
                        resource_id,
                        role: "signal",
                        content: &delta_content,
                        created_at: Some(delta_at),
                    },
                ],
                None,
            )
            .await?;

            let history = list_messages(&pool, thread_id, resource_id, 0, 10, Order::Asc).await?;
            assert_eq!(history.len(), 2);
            assert_eq!(history[0]["id"], "task-snapshot");
            assert_eq!(history[0]["role"], "signal");
            assert_eq!(history[0]["type"], "current-task-list");
            assert_eq!(
                history[0]["content"]["metadata"]["signal"]["metadata"]["state"]["version"],
                1
            );
            assert_eq!(
                history[0]["content"]["metadata"]["signal"]["metadata"]["value"]["tasks"],
                json!([task_value(&pending)])
            );

            let latest = &history[1];
            assert_eq!(latest["id"], "task-delta");
            assert_eq!(latest["role"], "signal");
            assert_eq!(latest["type"], "task-list-update");
            assert_eq!(
                latest["content"]["parts"][0]["text"],
                updated.signal.contents
            );
            let signal = &latest["content"]["metadata"]["signal"];
            assert_eq!(signal["metadata"]["state"]["id"], "tasks");
            assert_eq!(signal["metadata"]["state"]["mode"], "delta");
            assert_eq!(signal["metadata"]["state"]["version"], 2);
            assert_eq!(signal["metadata"]["state"]["threadId"], thread_id);
            assert_eq!(
                signal["metadata"]["value"]["tasks"],
                json!([task_value(&completed)])
            );
            assert_eq!(
                signal["metadata"]["delta"]["ops"],
                json!([{"op":"update","task":task_value(&completed)}])
            );
            Ok(())
        },
    )
    .await
}
