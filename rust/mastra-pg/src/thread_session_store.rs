//! Session-to-thread lookup and suspended-run listing, read from PostgreSQL for the approve,
//! decline and resume paths.
//!
//! `load_thread` is the stored thread under a session id (`queryThreadById`,
//! agent-controller-uT4kW9LT.js:8365). `suspended_runs_for_thread` is the storage half of
//! `listSuspendedRuns` (run-registry-CCh16a_c.js:94416): suspended agentic-loop rows, filtered by
//! agent, thread and resource with the pure rules in `mastra_sessions::suspended_runs`.

use mastra_sessions::Thread;
use mastra_sessions::suspended_runs::belongs_to_thread;
use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::workflow_legacy_snapshot::{decode_snapshot, status_expression};

/// Workflow names the run registry lists suspended runs under, in its iteration order
/// (run-registry-CCh16a_c.js:94452-94455): the two fixed names, then the agent's runtime loop name.
pub fn suspended_workflow_names(durable_loop_workflow: Option<&str>) -> Vec<&str> {
    let mut names = vec!["agentic-loop", "durable-agentic-loop"];
    if let Some(name) = durable_loop_workflow
        && !names.contains(&name)
    {
        names.push(name);
    }
    names
}

/// A suspended agentic-loop run that belongs to the requested thread.
#[derive(Clone, Debug, PartialEq)]
pub struct SuspendedRun {
    pub run_id: String,
    pub workflow_name: String,
    pub snapshot: Value,
}

/// The stored thread with this id, or `None` when no thread exists under it.
pub async fn load_thread(pool: &PgPool, thread_id: &str) -> Result<Option<Thread>, sqlx::Error> {
    let row = sqlx::query(
        "SELECT id, \"resourceId\", (EXTRACT(EPOCH FROM \"updatedAt\") * 1000)::bigint AS updated_at_ms \
         FROM mastra_threads WHERE id = $1",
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

/// The `resourceId` of the stored thread under this id, read without its timestamps: `None` when no thread
/// exists, `Some(None)` when the thread's resource is NULL. `transferOwnership` reads only the resource.
pub async fn load_thread_resource_id(
    pool: &PgPool,
    thread_id: &str,
) -> Result<Option<Option<String>>, sqlx::Error> {
    let row = sqlx::query("SELECT \"resourceId\" FROM mastra_threads WHERE id = $1")
        .bind(thread_id)
        .fetch_optional(pool)
        .await?;
    row.map(|row| row.try_get("resourceId")).transpose()
}

/// A candidate row as read from storage, before the run-level rules apply.
#[derive(Clone, Debug, PartialEq)]
pub struct SuspendedRow {
    pub run_id: String,
    pub workflow_name: String,
    pub row_resource_id: Option<String>,
    pub snapshot: Value,
}

/// Keeps the candidate rows that `listSuspendedRuns` would return for this agent, thread and
/// resource. Rows arrive in the caller's order and keep it.
pub fn runs_for_thread(
    rows: Vec<SuspendedRow>,
    agent_id: &str,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
) -> Vec<SuspendedRun> {
    rows.into_iter()
        .filter(|row| {
            belongs_to_thread(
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

/// Suspended agentic-loop runs of `agent_id` on `thread_id` and `resource_id`. An absent thread or
/// resource filter matches every run of the agent.
pub async fn suspended_runs_for_thread(
    pool: &PgPool,
    agent_id: &str,
    durable_loop_workflow: Option<&str>,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
) -> Result<Vec<SuspendedRun>, sqlx::Error> {
    let snapshot_type: String = sqlx::query_scalar(
        "SELECT data_type FROM information_schema.columns \
         WHERE table_schema = current_schema() AND table_name = 'mastra_workflow_snapshot' \
           AND column_name = 'snapshot'",
    )
    .fetch_one(pool)
    .await?;
    let status = status_expression("snapshot", &snapshot_type);
    let resource = resource_id.filter(|id| !id.is_empty());
    // A row with no resource stays a candidate: its run resource may come from memory info.
    let resource_filter = if resource.is_some() {
        " AND (\"resourceId\" = $2 OR \"resourceId\" IS NULL)"
    } else {
        ""
    };
    let query = format!(
        "SELECT run_id, workflow_name, \"resourceId\", snapshot::text AS snapshot \
         FROM mastra_workflow_snapshot \
         WHERE workflow_name = ANY($1::text[]) AND {status} = 'suspended'{resource_filter} \
         ORDER BY array_position($1::text[], workflow_name), \"createdAt\" DESC"
    );
    let workflows = suspended_workflow_names(durable_loop_workflow);
    let mut statement = sqlx::query(&query).bind(workflows);
    if let Some(resource) = resource {
        statement = statement.bind(resource);
    }
    let raw_rows = statement.fetch_all(pool).await?;
    let mut rows = Vec::with_capacity(raw_rows.len());
    for row in raw_rows {
        let raw: String = row.try_get("snapshot")?;
        let snapshot =
            decode_snapshot(&raw).map_err(|error| sqlx::Error::Decode(Box::new(error)))?;
        rows.push(SuspendedRow {
            run_id: row.try_get("run_id")?,
            workflow_name: row.try_get("workflow_name")?,
            row_resource_id: row.try_get("resourceId")?,
            snapshot,
        });
    }
    Ok(runs_for_thread(rows, agent_id, thread_id, resource_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(run_id: &str, agent: &str, thread: &str, resource: Option<&str>) -> SuspendedRow {
        SuspendedRow {
            run_id: run_id.to_owned(),
            workflow_name: "durable-agentic-loop".to_owned(),
            row_resource_id: resource.map(str::to_owned),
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
