use crate::sessions::Thread;
use crate::sessions::suspended_runs::belongs_to_thread;
use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::pg::workflow_step_reads::{
    SuspendedResource, SuspendedWorkflowFilter, SuspendedWorkflowReadError,
    load_suspended_workflow_snapshots,
};

pub fn suspended_workflow_names(durable_loop_workflow: Option<&str>) -> Vec<&str> {
    let mut names = vec!["agentic-loop", "durable-agentic-loop"];
    if let Some(name) = durable_loop_workflow
        && !names.contains(&name)
    {
        names.push(name);
    }
    names
}

#[derive(Clone, Debug, PartialEq)]
pub struct SuspendedRun {
    pub run_id: String,
    pub workflow_name: String,
    pub snapshot: Value,
}

pub async fn load_thread(pool: &PgPool, thread_id: &str) -> Result<Option<Thread>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT id, \"resourceId\", (EXTRACT(EPOCH FROM \"updatedAt\") * 1000)::bigint AS updated_at_ms \
         FROM scarlett_threads WHERE id = $1",
    )
    .bind(thread_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| {
        Ok(Thread {
            id: row.try_get("id")?,
            resource_id: row.try_get("resourceId")?,
            updated_at_ms: row.try_get("updated_at_ms")?,
        })
    })
    .transpose()
}

#[derive(Clone, Debug, PartialEq)]
pub struct SuspendedRow {
    pub run_id: String,
    pub workflow_name: String,
    pub row_resource_id: Option<String>,
    pub thread_id: String,
    pub snapshot: Value,
}

pub fn runs_for_thread(
    rows: Vec<SuspendedRow>,
    agent_id: &str,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
) -> Vec<SuspendedRun> {
    rows.into_iter()
        .filter(|row| {
            let canonical_thread_id = row.thread_id.as_str();
            if canonical_thread_id.is_empty()
                || thread_id
                    .filter(|thread_id| !thread_id.is_empty())
                    .is_some_and(|thread_id| canonical_thread_id != thread_id)
            {
                return false;
            }
            let Some(snapshot_thread_id) =
                crate::sessions::suspended_runs::memory_info(&row.snapshot)
                    .and_then(|info| info.get("threadId"))
                    .and_then(Value::as_str)
                    .filter(|thread_id| !thread_id.is_empty())
            else {
                return false;
            };
            canonical_thread_id == snapshot_thread_id
                && belongs_to_thread(
                    &row.snapshot,
                    row.row_resource_id.as_deref(),
                    agent_id,
                    thread_id,
                    resource_id,
                )
        })
        .map(|row| SuspendedRun {
            run_id: row.run_id,
            workflow_name: row.workflow_name,
            snapshot: row.snapshot,
        })
        .collect()
}

pub async fn suspended_runs_for_thread(
    pool: &PgPool,
    agent_id: &str,
    durable_loop_workflow: Option<&str>,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
) -> Result<Vec<SuspendedRun>, SuspendedWorkflowReadError> {
    let workflows = suspended_workflow_names(durable_loop_workflow);
    let filter = SuspendedWorkflowFilter {
        workflow_names: &workflows,
        thread_id: thread_id.filter(|id| !id.is_empty()),
        resource: resource_id
            .filter(|id| !id.is_empty())
            .map_or(SuspendedResource::Any, SuspendedResource::ExactOrMissing),
        ..Default::default()
    };
    let rows = load_suspended_workflow_snapshots(pool, filter)
        .await?
        .into_iter()
        .map(|row| SuspendedRow {
            run_id: row.run_id,
            workflow_name: row.workflow_name,
            row_resource_id: row.resource_id,
            thread_id: row.thread_id,
            snapshot: row.snapshot,
        })
        .collect();
    Ok(runs_for_thread(rows, agent_id, thread_id, resource_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rows_with_missing_or_conflicting_canonical_thread_ids_fail_closed() {
        let mut conflict = row("conflict", "agent-1", "t1", Some("r1"));
        conflict.snapshot["context"]["input"]["messageListState"]["memoryInfo"]["threadId"] =
            json!("t2");
        assert!(runs_for_thread(vec![conflict], "agent-1", Some("t1"), Some("r1")).is_empty());

        let mut missing = row("missing", "agent-1", "t1", Some("r1"));
        missing.snapshot["context"]["input"]["messageListState"] = json!({});
        assert!(runs_for_thread(vec![missing], "agent-1", Some("t1"), Some("r1")).is_empty());
    }

    fn row(run_id: &str, agent: &str, thread: &str, resource: Option<&str>) -> SuspendedRow {
        SuspendedRow {
            run_id: run_id.to_owned(),
            workflow_name: "durable-agentic-loop".to_owned(),
            row_resource_id: resource.map(str::to_owned),
            thread_id: thread.to_owned(),
            snapshot: json!({
                "status": "suspended",
                "context": {
                    "input": {
                        "agentId": agent,
                        "messageListState": {"memoryInfo": {"threadId": thread, "resourceId": "r1"}}
                    }
                }
            }),
        }
    }

    fn ids(runs: &[SuspendedRun]) -> Vec<&str> {
        runs.iter().map(|run| run.run_id.as_str()).collect()
    }

    #[test]
    fn keeps_only_runs_of_the_requested_agent_and_thread() {
        let rows = vec![
            row("a", "agent-1", "t1", Some("r1")),
            row("b", "agent-2", "t1", Some("r1")),
            row("c", "agent-1", "t2", Some("r1")),
        ];
        let runs = runs_for_thread(rows, "agent-1", Some("t1"), Some("r1"));
        assert_eq!(ids(&runs), vec!["a"]);
    }

    #[test]
    fn row_without_resource_takes_the_memory_info_resource() {
        let rows = vec![row("a", "agent-1", "t1", None)];
        let runs = runs_for_thread(rows, "agent-1", Some("t1"), Some("r1"));
        assert_eq!(ids(&runs), vec!["a"]);
    }

    #[test]
    fn row_resource_wins_over_memory_info_resource() {
        let rows = vec![row("a", "agent-1", "t1", Some("other"))];
        let runs = runs_for_thread(rows, "agent-1", Some("t1"), Some("r1"));
        assert!(runs.is_empty());
    }

    #[test]
    fn a_run_that_is_not_suspended_is_dropped() {
        let mut done = row("a", "agent-1", "t1", Some("r1"));
        done.snapshot["status"] = json!("success");
        let runs = runs_for_thread(vec![done], "agent-1", Some("t1"), Some("r1"));
        assert!(runs.is_empty());
    }

    #[test]
    fn absent_thread_and_resource_filters_match_every_run_of_the_agent() {
        let rows = vec![
            row("a", "agent-1", "t1", Some("r1")),
            row("b", "agent-1", "t2", Some("r9")),
        ];
        let runs = runs_for_thread(rows, "agent-1", None, None);
        assert_eq!(ids(&runs), vec!["a", "b"]);
    }
    #[test]
    fn workflow_names_list_fixed_names_then_runtime_loop_name() {
        assert_eq!(
            suspended_workflow_names(Some("custom-loop")),
            vec!["agentic-loop", "durable-agentic-loop", "custom-loop"]
        );
    }

    #[test]
    fn runtime_loop_name_equal_to_a_fixed_name_is_not_listed_twice() {
        assert_eq!(
            suspended_workflow_names(Some("durable-agentic-loop")),
            vec!["agentic-loop", "durable-agentic-loop"]
        );
    }

    #[test]
    fn absent_runtime_loop_name_lists_only_fixed_names() {
        assert_eq!(
            suspended_workflow_names(None),
            vec!["agentic-loop", "durable-agentic-loop"]
        );
    }
}
