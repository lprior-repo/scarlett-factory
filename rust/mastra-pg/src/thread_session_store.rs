//! Session-to-thread lookup and suspended-run listing, read from PostgreSQL for the approve,
//! decline, resume and list paths.
//!
//! `load_thread` is the stored thread under a session id (`queryThreadById`,
//! agent-controller-uT4kW9LT.js:8365). `suspended_runs_for_thread` is the storage half of
//! `listSuspendedRuns` (run-registry-CCh16a_c.js:94416): suspended agentic-loop rows, filtered by
//! agent, thread, resource and created-date bounds with the pure rules in
//! `mastra_sessions::suspended_runs`. `page_of` applies the page window.

use mastra_sessions::Thread;
use mastra_sessions::suspended_runs::{belongs_to_thread, memory_info};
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
    /// The run's thread: its memory info's thread id.
    pub thread_id: Option<String>,
    /// The run's resource: the row's, falling back to the memory info's.
    pub resource_id: Option<String>,
    /// The row's last update in UTC ISO-8601 with milliseconds (`suspendedAt`).
    pub updated_at: String,
    pub snapshot: Value,
}

/// Created-date bounds of `listSuspendedRuns` (`fromDate`, `toDate`), as UTC naive ISO-8601 text
/// such as `2026-01-02T03:04:05.000`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CreatedRange<'a> {
    pub from: Option<&'a str>,
    pub to: Option<&'a str>,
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

/// A candidate row as read from storage, before the run-level rules apply.
#[derive(Clone, Debug, PartialEq)]
pub struct SuspendedRow {
    pub run_id: String,
    pub workflow_name: String,
    pub row_resource_id: Option<String>,
    pub updated_at: String,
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
        .map(|row| {
            let info = memory_info(&row.snapshot);
            let run_thread = info
                .and_then(|info| info.get("threadId"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            let run_resource = row.row_resource_id.or_else(|| {
                info.and_then(|info| info.get("resourceId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
            SuspendedRun {
                run_id: row.run_id,
                workflow_name: row.workflow_name,
                thread_id: run_thread,
                resource_id: run_resource,
                updated_at: row.updated_at,
                snapshot: row.snapshot,
            }
        })
        .collect()
}

/// The page window `listSuspendedRuns` applies (run-registry-CCh16a_c.js:94434): with both
/// `perPage` and `page`, the requested slice of the matches; otherwise every match. `total` is the
/// number of matches either way.
pub fn page_of<T>(matches: Vec<T>, per_page: Option<usize>, page: Option<usize>) -> (Vec<T>, usize) {
    let total = matches.len();
    let runs = match (per_page, page) {
        (Some(per_page), Some(page)) => matches
            .into_iter()
            .skip(page.saturating_mul(per_page))
            .take(per_page)
            .collect(),
        _ => matches,
    };
    (runs, total)
}

/// Suspended agentic-loop runs of `agent_id` on `thread_id` and `resource_id`, created within
/// `created`. An absent thread or resource filter matches every run of the agent.
pub async fn suspended_runs_for_thread(
    pool: &PgPool,
    agent_id: &str,
    durable_loop_workflow: Option<&str>,
    thread_id: Option<&str>,
    resource_id: Option<&str>,
    created: CreatedRange<'_>,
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
    let mut conditions = vec![
        "workflow_name = ANY($1::text[])".to_owned(),
        format!("{status} = 'suspended'"),
    ];
    let mut binds: Vec<&str> = Vec::new();
    // A row with no resource stays a candidate: its run resource may come from memory info.
    if let Some(resource) = resource {
        binds.push(resource);
        conditions.push(format!(
            "(\"resourceId\" = ${} OR \"resourceId\" IS NULL)",
            binds.len() + 1
        ));
    }
    if let Some(from) = created.from {
        binds.push(from);
        conditions.push(format!("\"createdAt\" >= ${}::timestamp", binds.len() + 1));
    }
    if let Some(to) = created.to {
        binds.push(to);
        conditions.push(format!("\"createdAt\" <= ${}::timestamp", binds.len() + 1));
    }
    let query = format!(
        "SELECT run_id, workflow_name, \"resourceId\", snapshot::text AS snapshot, \
         to_char(COALESCE(\"updatedAtZ\", \"updatedAt\") AT TIME ZONE 'UTC', \
         'YYYY-MM-DD\"T\"HH24:MI:SS.MS\"Z\"') AS updated_at \
         FROM mastra_workflow_snapshot WHERE {} \
         ORDER BY array_position($1::text[], workflow_name), \"createdAt\" DESC",
        conditions.join(" AND ")
    );
    let workflows = suspended_workflow_names(durable_loop_workflow);
    let mut statement = sqlx::query(&query).bind(workflows);
    for bind in binds {
        statement = statement.bind(bind);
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
            updated_at: row.try_get("updated_at")?,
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
            updated_at: "2026-01-02T03:04:05.000Z".to_owned(),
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
        assert_eq!(runs[0].resource_id.as_deref(), Some("r1"));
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
    fn run_carries_its_thread_resource_and_update_time() {
        let runs = runs_for_thread(
            vec![row("a", "agent-1", "t1", Some("r1"))],
            "agent-1",
            None,
            None,
        );
        assert_eq!(runs[0].thread_id.as_deref(), Some("t1"));
        assert_eq!(runs[0].resource_id.as_deref(), Some("r1"));
        assert_eq!(runs[0].updated_at, "2026-01-02T03:04:05.000Z");
    }

    #[test]
    fn page_window_without_both_perpage_and_page_returns_every_match() {
        let (runs, total) = page_of(vec!["a", "b", "c"], Some(1), None);
        assert_eq!((runs, total), (vec!["a", "b", "c"], 3));
    }

    #[test]
    fn page_window_returns_the_requested_slice_and_total_of_all_matches() {
        let (runs, total) = page_of(vec!["a", "b", "c"], Some(2), Some(1));
        assert_eq!((runs, total), (vec!["c"], 3));
    }

    #[test]
    fn page_window_past_the_last_page_is_empty_with_the_total() {
        let (runs, total) = page_of(vec!["a"], Some(1), Some(5));
        assert_eq!((runs, total), (Vec::<&str>::new(), 1));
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
