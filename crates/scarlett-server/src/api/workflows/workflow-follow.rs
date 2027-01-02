use std::{
    collections::{HashMap, hash_map::Entry},
    time::Duration,
};

use axum::{
    body::{Body, Bytes},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use futures_util::stream;
use scarlett_runtime::pg::workflow_snapshot_compat::{
    MAX_WORKFLOW_RUN_DETAIL_BYTES, WorkflowRunDetailError,
    read_v2_workflow_run_detail_project_in_tx,
};
use serde_json::Value;
use sqlx::{PgPool, Postgres, Transaction};
use tokio::time::{Instant, sleep_until, timeout_at};

use super::super::workflow_stream as wire;
use super::{error, execution::MountedRun};

const POLL_DELAY: Duration = Duration::from_millis(250);
const READ_BUDGET: Duration = Duration::from_secs(5);
const FOLLOW_BUDGET: Duration = Duration::from_secs(15);
const MAX_CALLS: usize = 16_384;
const MAX_OUTPUT_BYTES: usize = 2 * MAX_WORKFLOW_RUN_DETAIL_BYTES as usize;

#[derive(Debug, thiserror::Error)]
enum FollowError {
    #[error("Workflow snapshot exceeds the run read budget")]
    ReadBudget,
    #[error("Workflow observation exceeded its time budget")]
    TimeBudget,
    #[error("Workflow observation exceeded its output budget")]
    OutputBudget,
    #[error("Error observing workflow run")]
    Database(#[source] sqlx::Error),
    #[error("Error observing workflow run")]
    Snapshot(#[source] WorkflowRunDetailError),
}

impl From<sqlx::Error> for FollowError {
    fn from(error: sqlx::Error) -> Self {
        if let sqlx::Error::Database(cause) = &error
            && cause.code().as_deref() == Some("57014")
        {
            return Self::ReadBudget;
        }
        Self::Database(error)
    }
}

impl From<WorkflowRunDetailError> for FollowError {
    fn from(error: WorkflowRunDetailError) -> Self {
        match error {
            WorkflowRunDetailError::Budget => Self::ReadBudget,
            WorkflowRunDetailError::Database(error) => error.into(),
            error => Self::Snapshot(error),
        }
    }
}

#[derive(PartialEq, Eq, sqlx::FromRow)]
struct Revision {
    run_token: String,
    transaction_id: String,
    last_seq: i32,
    active: bool,
    terminal: bool,
}

#[derive(sqlx::FromRow)]
struct StepVersion {
    step_id: String,
    last_seq: i32,
}

struct Snapshot {
    revision: Revision,
    run: Value,
    steps: HashMap<String, i32>,
}

enum Read {
    End,
    Unchanged,
    Changed(Snapshot),
}

async fn read(
    pool: &PgPool,
    workflow_id: &str,
    run_id: &str,
    project_id: &str,
    previous: Option<&Revision>,
) -> Result<Read, FollowError> {
    let mut tx = pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    sqlx::query(
        "SELECT set_config('statement_timeout', LEAST(COALESCE(NULLIF(setting::int, 0), 4000), 4000)::text, true) FROM pg_settings WHERE name = 'statement_timeout'",
    )
    .execute(&mut *tx)
    .await?;
    let revision = sqlx::query_as::<_, Revision>(
        r#"SELECT "runToken" AS run_token, xmin::text AS transaction_id, "lastSeq" AS last_seq,
                  status = 'running' AS active,
                  status IN ('success', 'failed', 'canceled', 'tripwire', 'bailed', 'skipped') AS terminal
           FROM public.scarlett_workflow_runs
           WHERE workflow_name = $1 AND run_id = $2 AND project_id = $3"#,
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(project_id)
    .fetch_optional(&mut *tx)
    .await?;
    let outcome = match revision {
        None => Read::End,
        Some(revision) if previous == Some(&revision) => Read::Unchanged,
        Some(revision) if previous.is_some_and(|p| p.run_token != revision.run_token) => Read::End,
        Some(revision) => read_snapshot(&mut tx, workflow_id, run_id, project_id, revision).await?,
    };
    tx.commit().await?;
    Ok(outcome)
}

async fn read_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    workflow_id: &str,
    run_id: &str,
    project_id: &str,
    revision: Revision,
) -> Result<Read, FollowError> {
    let Some(detail) =
        read_v2_workflow_run_detail_project_in_tx(tx, workflow_id, run_id, project_id, None)
            .await?
    else {
        return Ok(Read::End);
    };
    let steps = sqlx::query_as::<_, StepVersion>(
        r#"SELECT step_id, MAX(seq) AS last_seq
           FROM public.scarlett_workflow_run_entries
           WHERE workflow_name = $1 AND run_id = $2 AND kind IN ('step', 'step-patch')
             AND step_id IS NOT NULL
           GROUP BY step_id HAVING bool_or(kind = 'step')"#,
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_all(&mut **tx)
    .await?
    .into_iter()
    .map(|version| (version.step_id, version.last_seq))
    .collect();
    Ok(Read::Changed(Snapshot {
        revision,
        run: detail.snapshot,
        steps,
    }))
}

#[derive(PartialEq, Eq, Hash)]
struct Call {
    index: usize,
    step_id: String,
    started_at: i64,
}

#[derive(Default)]
struct SeenCall {
    result_seq: Option<i32>,
}

struct Follow {
    pool: PgPool,
    workflow_id: String,
    run_id: String,
    project_id: String,
    deadline: Instant,
    revision: Revision,
    older_data: bool,
    started: bool,
    seen: HashMap<Call, SeenCall>,
    state: Option<Value>,
    remaining: usize,
    skip_events: usize,
    initial: Option<Bytes>,
}

impl Follow {
    fn initial(
        run: MountedRun<'_>,
        snapshot: Snapshot,
        deadline: Instant,
        offset: usize,
        older_data: bool,
    ) -> Result<Self, FollowError> {
        let mut follow = Self {
            pool: run.pool.clone(),
            workflow_id: run.workflow_id.to_owned(),
            run_id: run.run_id.to_owned(),
            project_id: run.project_id.unwrap_or_default().to_owned(),
            deadline,
            revision: snapshot.revision,
            older_data,
            started: false,
            seen: HashMap::new(),
            state: None,
            remaining: MAX_OUTPUT_BYTES,
            skip_events: offset,
            initial: None,
        };
        follow.initial = follow.encode(&snapshot.run, &snapshot.steps, !follow.revision.active)?;
        follow.skip_events = 0;
        Ok(follow)
    }

    fn encode(
        &mut self,
        run: &Value,
        steps: &HashMap<String, i32>,
        finite_capture: bool,
    ) -> Result<Option<Bytes>, FollowError> {
        let mut batch = String::new();
        if !self.older_data {
            self.start(&mut batch)?;
            if let Some(state) = run.get("value").filter(|state| !state.is_null()) {
                if self.state.as_ref() != Some(state) {
                    let event = serde_json::json!({"type":"workflow-state", "runId":self.run_id, "from":"WORKFLOW", "payload":{"state":state}}).to_string();
                    self.emit(&mut batch, &event)?;
                    self.state = Some(state.clone());
                }
            }
        }
        let path = wire::executed_step_ids(run).enumerate();
        for (index, id) in path {
            if index >= MAX_CALLS {
                return Err(FollowError::OutputBudget);
            }
            let (Some(&seq), Some(record)) = (steps.get(id), run["context"].get(id)) else {
                continue;
            };
            self.start(&mut batch)?;
            let result_ready =
                finite_capture || !matches!(record["status"].as_str(), Some("running" | "pending"));
            self.emit_step(&mut batch, index, id, seq, record, result_ready)?;
        }
        if !self.revision.active {
            self.start(&mut batch)?;
        }
        if self.revision.terminal {
            let finish = if self.older_data {
                wire::older_finish(&self.run_id)
            } else {
                wire::workflow_finish(&self.run_id, run)
            };
            self.emit(&mut batch, &finish)?;
        }
        Ok((!batch.is_empty()).then(|| Bytes::from(batch)))
    }

    fn emit(&mut self, batch: &mut String, event: &str) -> Result<(), FollowError> {
        if self.skip_events > 0 {
            self.skip_events -= 1;
            return Ok(());
        }
        push(batch, &mut self.remaining, event)
    }

    fn start(&mut self, batch: &mut String) -> Result<(), FollowError> {
        if !self.started {
            let event = if self.older_data {
                wire::older_start(&self.run_id)
            } else {
                wire::workflow_start(&self.workflow_id, &self.run_id)
            };
            self.emit(batch, &event)?;
            self.started = true;
        }
        Ok(())
    }

    fn emit_step(
        &mut self,
        batch: &mut String,
        index: usize,
        id: &str,
        seq: i32,
        record: &Value,
        result_ready: bool,
    ) -> Result<(), FollowError> {
        let call = Call {
            index,
            step_id: id.to_owned(),
            started_at: record["startedAt"].as_i64().map_or(0, |time| time),
        };
        let at_capacity = self.seen.len() >= MAX_CALLS;
        let (new_call, new_result, new_finish) = match self.seen.entry(call) {
            Entry::Occupied(mut entry) => {
                let seen = entry.get_mut();
                let new_result =
                    result_ready && seen.result_seq.is_none_or(|previous| previous < seq);
                let new_finish = new_result && seen.result_seq.is_none();
                if new_result {
                    seen.result_seq = Some(seq);
                }
                (false, new_result, new_finish)
            }
            Entry::Vacant(_) if at_capacity => {
                return Err(FollowError::OutputBudget);
            }
            Entry::Vacant(entry) => {
                entry.insert(SeenCall {
                    result_seq: result_ready.then_some(seq),
                });
                (true, result_ready, result_ready)
            }
        };
        if !new_call && !new_result {
            return Ok(());
        }
        let (start, result, finish) = if self.older_data {
            let [start, result, finish] =
                wire::older_step_events(&self.workflow_id, &self.run_id, id, record, index);
            (start, result, Some(finish))
        } else {
            let [start, result] =
                wire::workflow_step_events(&self.workflow_id, &self.run_id, id, record, index);
            (start, result, None)
        };
        if new_call {
            self.emit(batch, &start)?;
        }
        if new_result {
            self.emit(batch, &result)?;
            if new_finish && let Some(finish) = finish.as_deref() {
                self.emit(batch, finish)?;
            }
        }
        Ok(())
    }

    async fn next(&mut self) -> Result<Option<Bytes>, FollowError> {
        if self.revision.active && Instant::now() >= self.deadline {
            return Err(FollowError::TimeBudget);
        }
        if let Some(initial) = self.initial.take() {
            return Ok(Some(initial));
        }
        while self.revision.active {
            let wake = Instant::now() + POLL_DELAY;
            timeout_at(self.deadline, sleep_until(wake))
                .await
                .map_err(|_| FollowError::TimeBudget)?;
            match self.poll().await? {
                Read::End => return Ok(None),
                Read::Unchanged => continue,
                Read::Changed(snapshot) => {
                    self.revision = snapshot.revision;
                    if let Some(chunk) = self.encode(&snapshot.run, &snapshot.steps, false)? {
                        return Ok(Some(chunk));
                    }
                }
            }
        }
        Ok(None)
    }

    async fn poll(&self) -> Result<Read, FollowError> {
        let read_deadline = Instant::now() + READ_BUDGET;
        timeout_at(
            read_deadline.min(self.deadline),
            read(
                &self.pool,
                &self.workflow_id,
                &self.run_id,
                &self.project_id,
                Some(&self.revision),
            ),
        )
        .await
        .map_err(|_| {
            if self.deadline <= read_deadline {
                FollowError::TimeBudget
            } else {
                FollowError::ReadBudget
            }
        })?
    }
}

fn push(batch: &mut String, remaining: &mut usize, event: &str) -> Result<(), FollowError> {
    let size = event
        .len()
        .checked_add(1)
        .ok_or(FollowError::OutputBudget)?;
    *remaining = remaining
        .checked_sub(size)
        .ok_or(FollowError::OutputBudget)?;
    batch.push_str(event);
    batch.push(wire::RECORD_SEPARATOR);
    Ok(())
}

#[cfg(test)]
pub(super) async fn observe_run(run: MountedRun<'_>, headers: &HeaderMap) -> Response {
    observe(run, 0, true, headers).await
}

pub(super) async fn observe_v2_run(
    run: MountedRun<'_>,
    offset: usize,
    headers: &HeaderMap,
) -> Response {
    observe(run, offset, false, headers).await
}

pub(super) async fn observe(
    run: MountedRun<'_>,
    offset: usize,
    older_data: bool,
    headers: &HeaderMap,
) -> Response {
    if run.run_id.is_empty() {
        return error(StatusCode::NOT_FOUND, "Workflow run not found", headers);
    }
    let Some(project_id) = run.project_id else {
        return error(StatusCode::NOT_FOUND, "Workflow run not found", headers);
    };
    match tokio::time::timeout(
        READ_BUDGET,
        read(run.pool, run.workflow_id, run.run_id, project_id, None),
    )
    .await
    {
        Ok(Ok(Read::Changed(snapshot))) => response(
            run,
            snapshot,
            Instant::now() + FOLLOW_BUDGET,
            offset,
            older_data,
            headers,
        ),
        Ok(Ok(Read::End | Read::Unchanged)) => {
            error(StatusCode::NOT_FOUND, "Workflow run not found", headers)
        }
        Ok(Err(cause)) => admission_failure(cause, headers),
        Err(_) => admission_failure(FollowError::ReadBudget, headers),
    }
}

fn response(
    run: MountedRun<'_>,
    snapshot: Snapshot,
    deadline: Instant,
    offset: usize,
    older_data: bool,
    headers: &HeaderMap,
) -> Response {
    let follow = match Follow::initial(run, snapshot, deadline, offset, older_data) {
        Ok(follow) => follow,
        Err(cause) => return admission_failure(cause, headers),
    };
    if !follow.revision.active {
        let body = follow.initial.map_or_else(Body::empty, Body::from);
        return wire::respond(body, headers);
    }
    let body = Body::from_stream(stream::try_unfold(follow, |mut follow| async move {
        match follow.next().await {
            Ok(value) => Ok(value.map(|bytes| (bytes, follow))),
            Err(cause) => {
                tracing::warn!(%cause, "Workflow observation stopped");
                Err(cause)
            }
        }
    }));
    wire::respond(body, headers)
}

fn admission_failure(cause: FollowError, headers: &HeaderMap) -> Response {
    let status = match cause {
        FollowError::ReadBudget | FollowError::OutputBudget => StatusCode::PAYLOAD_TOO_LARGE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    tracing::warn!(%cause, "Workflow observation could not start");
    error(status, &cause.to_string(), headers)
}

#[cfg(test)]
mod tests {
    use std::{
        error::Error,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };

    use futures_util::StreamExt;
    use replay_db_rs::{ReplayDb, ToolPaths};
    use scarlett_runtime::pg::{
        workflow_run_checkpoints::{
            WorkflowRunCheckpointRequest, write_workflow_run_checkpoint_in_tx,
        },
        workflow_schema::initialize_public_workflow_schema,
    };
    use serde_json::{Map, json};
    use sqlx::postgres::PgPoolOptions;
    use tokio::{sync::Notify, time::timeout};

    use super::*;

    /// Merges a header patch into a run that is still running, as a writer would.
    async fn finish_running_run(
        pool: &sqlx::PgPool,
        run_id: &str,
        patch: Map<String, serde_json::Value>,
    ) -> Result<Option<()>, sqlx::Error> {
        let updated = sqlx::query(
            r#"UPDATE public.scarlett_workflow_runs
               SET header = header::jsonb || $3::jsonb, status = COALESCE($3::jsonb ->> 'status', status),
                   "updatedAt" = statement_timestamp(), "updatedAtZ" = statement_timestamp()
               WHERE workflow_name = $1 AND run_id = $2 AND status = 'running'"#,
        )
        .bind(WORKFLOW)
        .bind(run_id)
        .bind(sqlx::types::Json(patch))
        .execute(pool)
        .await?;
        Ok((updated.rows_affected() == 1).then_some(()))
    }

    const WORKFLOW: &str = "code-agent-input-processor";
    const PROJECT: &str = "11111111-1111-1111-1111-111111111111";
    const TEST_TIMEOUT: Duration = Duration::from_secs(3);
    type TestResult<T = ()> = Result<T, Box<dyn Error>>;

    async fn database() -> TestResult<(ReplayDb, PgPool)> {
        let db = ReplayDb::start(ToolPaths::from_path()?).await?;
        let pool = PgPoolOptions::new()
            .max_connections(4)
            .connect(&db.url())
            .await?;
        initialize_public_workflow_schema(&pool).await?;
        Ok((db, pool))
    }

    fn mounted<'a>(pool: &'a PgPool, run_id: &'a str) -> MountedRun<'a> {
        MountedRun {
            pool,
            workflow_id: WORKFLOW,
            workflow: &Value::Null,
            run_id,
            project_id: Some(PROJECT),
        }
    }

    async fn checkpoint(
        tx: &mut Transaction<'_, Postgres>,
        run_id: &str,
        status: &str,
        step_status: Option<&str>,
    ) -> TestResult {
        let mut steps = Map::new();
        if let Some(step_status) = step_status {
            steps.insert(
                "test-step".to_owned(),
                json!({
                    "status":step_status, "startedAt":10, "endedAt":20, "output":{"value":42}
                }),
            );
        }
        let header = json!({"status":status, "runId":run_id, "stepExecutionPath":["test-step"]});
        write_workflow_run_checkpoint_in_tx(
            tx,
            WorkflowRunCheckpointRequest {
                workflow_name: WORKFLOW,
                run_id,
                resource_id: None,
                project_id: Some(PROJECT),
                thread_id: None,
                header: &header,
                steps: &steps,
                state: None,
                state_base: None,
                state_patch: None,
                expected_status: None,
                fence: None,
            },
        )
        .await?
        .ok_or("checkpoint was not written")?;
        Ok(())
    }

    fn frames(bytes: &[u8]) -> TestResult<Vec<Value>> {
        assert_eq!(
            bytes.last(),
            Some(&0x1e),
            "a complete final record must be framed"
        );
        Ok(std::str::from_utf8(bytes)?
            .split_terminator('\u{1e}')
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?)
    }

    fn types(events: &[Value]) -> Vec<&str> {
        events
            .iter()
            .map(|event| event["type"].as_str().expect("event type"))
            .collect()
    }

    async fn open(pool: &PgPool, run_id: &str) -> axum::body::BodyDataStream {
        let mut headers = HeaderMap::new();
        headers.insert("origin", "http://localhost".parse().expect("test origin"));
        let response = observe_run(mounted(pool, run_id), &headers).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/plain");
        assert_eq!(
            response.headers()["access-control-allow-origin"],
            "http://localhost"
        );
        response.into_body().into_data_stream()
    }

    async fn open_v2(pool: &PgPool, run_id: &str, offset: usize) -> axum::body::BodyDataStream {
        let mut headers = HeaderMap::new();
        headers.insert("origin", "http://localhost".parse().expect("test origin"));
        let response = observe_v2_run(mounted(pool, run_id), offset, &headers).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/plain");
        assert_eq!(
            response.headers()["access-control-allow-origin"],
            "http://localhost"
        );
        response.into_body().into_data_stream()
    }

    #[tokio::test]
    async fn concurrent_observers_only_receive_committed_step_versions() -> TestResult {
        let (_db, pool) = database().await?;
        let run_id = "follow-commit";
        let mut tx = pool.begin().await?;
        checkpoint(&mut tx, run_id, "running", Some("running")).await?;
        tx.commit().await?;

        let (mut a, mut b) = tokio::join!(open(&pool, run_id), open(&pool, run_id));
        let initial = a.next().await.ok_or("first observer closed")??;
        assert_eq!(initial, b.next().await.ok_or("second observer closed")??);
        let initial = frames(&initial)?;
        assert_eq!(types(&initial), ["start", "step-start"]);
        let call_id = initial[1]["payload"]["stepCallId"].clone();
        assert!(call_id.is_string());

        let mut tx = pool.begin().await?;
        checkpoint(&mut tx, run_id, "running", Some("success")).await?;
        let (a_wait, b_wait) = tokio::join!(
            timeout(POLL_DELAY * 3, a.next()),
            timeout(POLL_DELAY * 3, b.next()),
        );
        assert!(
            a_wait.is_err() && b_wait.is_err(),
            "uncommitted step must be invisible"
        );
        tx.commit().await?;
        let (a_result, b_result) = tokio::join!(
            timeout(TEST_TIMEOUT, a.next()),
            timeout(TEST_TIMEOUT, b.next())
        );
        let result = a_result?.ok_or("first observer missed result")??;
        assert_eq!(result, b_result?.ok_or("second observer missed result")??);
        let result = frames(&result)?;
        assert_eq!(types(&result), ["step-result", "step-finish"]);
        assert_eq!(result[0]["payload"]["output"], json!({"value":42}));
        for event in result {
            assert_eq!(event["payload"]["stepCallId"], call_id);
        }

        let mut tx = pool.begin().await?;
        checkpoint(&mut tx, run_id, "running", Some("success")).await?;
        tx.commit().await?;
        let (a_repeat, b_repeat) = tokio::join!(
            timeout(TEST_TIMEOUT, a.next()),
            timeout(TEST_TIMEOUT, b.next())
        );
        let repeat = a_repeat?.ok_or("equal payload at a new sequence was lost")??;
        assert_eq!(
            repeat,
            b_repeat?.ok_or("second observer missed new sequence")??
        );
        assert_eq!(types(&frames(&repeat)?), ["step-result"]);
        assert_eq!(frames(&repeat)?[0]["payload"]["stepCallId"], call_id);

        let changed = finish_running_run(
            &pool,
            run_id,
            Map::from_iter([("status".to_owned(), json!("success"))]),
        )
        .await?;
        assert!(changed.is_some());
        let (a_finish, b_finish) = tokio::join!(
            timeout(TEST_TIMEOUT, a.next()),
            timeout(TEST_TIMEOUT, b.next())
        );
        let finish = a_finish?.ok_or("first observer missed finish")??;
        assert_eq!(finish, b_finish?.ok_or("second observer missed finish")??);
        assert_eq!(
            frames(&finish)?,
            [json!({"type":"finish", "payload":{"runId":run_id}})]
        );
        assert!(timeout(TEST_TIMEOUT, a.next()).await?.is_none());
        assert!(timeout(TEST_TIMEOUT, b.next()).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn v2_observer_streams_committed_state_changes() -> TestResult {
        let (_db, pool) = database().await?;
        let run_id = "follow-state-changes";
        let mut tx = pool.begin().await?;
        let header = json!({"status":"running", "runId":run_id, "stepExecutionPath":[]});
        let steps = Map::new();
        let initial = json!({"count":1});
        write_workflow_run_checkpoint_in_tx(&mut tx, WorkflowRunCheckpointRequest {
            workflow_name: WORKFLOW, run_id, resource_id: None, project_id: Some(PROJECT),
            thread_id: None, header: &header, steps: &steps, state: Some(&initial),
            state_base: None, state_patch: None, expected_status: None, fence: None,
        }).await?.ok_or("initial state not written")?;
        tx.commit().await?;
        let mut body = open_v2(&pool, run_id, 0).await;
        let first = frames(&body.next().await.ok_or("missing initial state")??)?;
        assert_eq!(types(&first), ["workflow-start", "workflow-state"]);
        assert_eq!(first[1]["payload"]["state"], initial);
        let changed = json!({"count":2});
        let mut tx = pool.begin().await?;
        write_workflow_run_checkpoint_in_tx(&mut tx, WorkflowRunCheckpointRequest {
            workflow_name: WORKFLOW, run_id, resource_id: None, project_id: Some(PROJECT),
            thread_id: None, header: &header, steps: &steps, state: Some(&changed),
            state_base: None, state_patch: None, expected_status: None, fence: None,
        }).await?.ok_or("updated state not written")?;
        tx.commit().await?;
        let update = timeout(TEST_TIMEOUT, body.next()).await?.ok_or("missing state update")??;
        let update = frames(&update)?;
        assert_eq!(types(&update), ["workflow-state"]);
        assert_eq!(update[0]["payload"]["state"], changed);
        Ok(())
    }

    #[tokio::test]
    async fn v2_observer_follows_committed_changes_and_emits_terminal_frame() -> TestResult {
        let (_db, pool) = database().await?;
        let run_id = "follow-v2-terminal";
        let mut tx = pool.begin().await?;
        checkpoint(&mut tx, run_id, "running", Some("running")).await?;
        tx.commit().await?;

        let mut body = open_v2(&pool, run_id, 0).await;
        let initial = body.next().await.ok_or("missing initial v2 frame")??;
        assert_eq!(
            types(&frames(&initial)?),
            ["workflow-start", "workflow-state", "workflow-step-start"]
        );

        let mut tx = pool.begin().await?;
        checkpoint(&mut tx, run_id, "running", Some("success")).await?;
        tx.commit().await?;
        let result = timeout(TEST_TIMEOUT, body.next())
            .await?
            .ok_or("observer missed committed step result")??;
        assert_eq!(types(&frames(&result)?), ["workflow-step-result"]);

        finish_running_run(
            &pool,
            run_id,
            Map::from_iter([
                ("status".to_owned(), json!("success")),
                ("result".to_owned(), json!({"value":42})),
            ]),
        )
        .await?
        .ok_or("terminal workflow status was not committed")?;
        let finish = timeout(TEST_TIMEOUT, body.next())
            .await?
            .ok_or("observer missed terminal frame")??;
        let finish = frames(&finish)?;
        assert_eq!(types(&finish), ["workflow-finish"]);
        assert_eq!(finish[0]["payload"]["workflowStatus"], "success");
        assert_eq!(
            finish[0]["payload"]["finalWorkflowResult"],
            json!({"value":42})
        );
        assert_eq!(finish[0]["payload"]["output"]["usage"], json!({}));
        assert!(timeout(TEST_TIMEOUT, body.next()).await?.is_none());
        Ok(())
    }
    #[tokio::test]
    async fn v2_observer_offset_does_not_skip_future_live_events() -> TestResult {
        let (_db, pool) = database().await?;
        let run_id = "follow-v2-offset-live";
        let mut tx = pool.begin().await?;
        checkpoint(&mut tx, run_id, "running", Some("running")).await?;
        tx.commit().await?;

        let mut body = open_v2(&pool, run_id, 3).await;
        let mut tx = pool.begin().await?;
        checkpoint(&mut tx, run_id, "running", Some("success")).await?;
        tx.commit().await?;
        let result = timeout(TEST_TIMEOUT, body.next())
            .await?
            .ok_or("offset incorrectly skipped a future live result")??;
        assert_eq!(types(&frames(&result)?), ["workflow-step-result"]);

        finish_running_run(
            &pool,
            run_id,
            Map::from_iter([("status".to_owned(), json!("success"))]),
        )
        .await?
        .ok_or("terminal workflow status was not committed")?;
        let finish = timeout(TEST_TIMEOUT, body.next())
            .await?
            .ok_or("offset incorrectly skipped a future terminal frame")??;
        assert_eq!(types(&frames(&finish)?), ["workflow-finish"]);
        Ok(())
    }

    #[tokio::test]
    async fn v2_observer_offset_resumes_and_can_skip_past_terminal_frame() -> TestResult {
        let (_db, pool) = database().await?;
        let run_id = "follow-v2-offset";
        let mut tx = pool.begin().await?;
        checkpoint(&mut tx, run_id, "success", Some("success")).await?;
        tx.commit().await?;
        let mut body = open_v2(&pool, run_id, 3).await;
        let resumed = timeout(TEST_TIMEOUT, body.next())
            .await?
            .ok_or("offset observer omitted cached suffix")??;
        let resumed = frames(&resumed)?;
        assert_eq!(types(&resumed), ["workflow-step-result", "workflow-finish"]);
        assert_eq!(resumed[0]["payload"]["output"], json!({"value":42}));
        assert!(timeout(TEST_TIMEOUT, body.next()).await?.is_none());

        let mut past_end = open_v2(&pool, run_id, 5).await;
        assert!(timeout(TEST_TIMEOUT, past_end.next()).await?.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn running_without_committed_steps_does_not_emit_an_initial_frame() -> TestResult {
        let (_db, pool) = database().await?;
        let run_id = "follow-empty";
        let mut tx = pool.begin().await?;
        checkpoint(&mut tx, run_id, "running", None).await?;
        tx.commit().await?;
        let mut body = open(&pool, run_id).await;
        assert!(timeout(POLL_DELAY * 3, body.next()).await.is_err());
        drop(body);
        Ok(())
    }

    #[tokio::test]
    async fn dropping_the_body_cancels_an_in_flight_poll() -> TestResult {
        struct CancelSignal(Arc<Notify>);
        impl Drop for CancelSignal {
            fn drop(&mut self) {
                self.0.notify_one();
            }
        }

        let (db, writer) = database().await?;
        let run_id = "follow-disconnect";
        let mut tx = writer.begin().await?;
        checkpoint(&mut tx, run_id, "running", None).await?;
        tx.commit().await?;

        let block = Arc::new(AtomicBool::new(false));
        let entered = Arc::new(Notify::new());
        let dropped = Arc::new(Notify::new());
        let observer_pool = PgPoolOptions::new()
            .max_connections(1)
            .before_acquire({
                let (block, entered, dropped) = (block.clone(), entered.clone(), dropped.clone());
                move |_, _| {
                    let (block, entered, dropped) =
                        (block.clone(), entered.clone(), dropped.clone());
                    Box::pin(async move {
                        if block.load(Ordering::Relaxed) {
                            let _drop_signal = CancelSignal(dropped);
                            entered.notify_one();
                            std::future::pending::<()>().await;
                        }
                        Ok(true)
                    })
                }
            })
            .connect(&db.url())
            .await?;
        let mut body = open(&observer_pool, run_id).await;
        block.store(true, Ordering::Relaxed);
        let mut next = Box::pin(body.next());
        tokio::select! {
            did_enter = timeout(TEST_TIMEOUT, entered.notified()) => did_enter?,
            _ = &mut next => return Err("observation ended before reading".into()),
        }
        drop(next);
        drop(body);
        timeout(TEST_TIMEOUT, dropped.notified()).await?;
        block.store(false, Ordering::Relaxed);
        let mut connection = timeout(TEST_TIMEOUT, observer_pool.acquire()).await??;
        let value: i32 = sqlx::query_scalar("SELECT 1").fetch_one(&mut *connection).await?;
        assert_eq!(value, 1);
        Ok(())
    }

    #[tokio::test]
    async fn initial_terminal_and_suspended_runs_are_finite_older_captures() -> TestResult {
        let (_db, pool) = database().await?;
        for status in ["success", "suspended", "pending"] {
            let mut tx = pool.begin().await?;
            checkpoint(
                &mut tx,
                status,
                status,
                (status != "pending").then_some(status),
            )
            .await?;
            tx.commit().await?;
            let mut body = open(&pool, status).await;
            let bytes = timeout(TEST_TIMEOUT, body.next())
                .await?
                .ok_or("missing capture")??;
            assert!(timeout(TEST_TIMEOUT, body.next()).await?.is_none());
            let events = frames(&bytes)?;
            let expected: &[&str] = match status {
                "success" => &[
                    "start",
                    "step-start",
                    "step-result",
                    "step-finish",
                    "finish",
                ],
                "suspended" => &["start", "step-start", "step-result", "step-finish"],
                _ => &["start"],
            };
            assert_eq!(types(&events), expected);
            assert_eq!(
                events[0],
                json!({"type":"start", "payload":{"runId":status}})
            );
            if status == "pending" {
                continue;
            }
            assert_eq!(events[1]["payload"]["id"], "test-step");
            assert_eq!(events[2]["payload"]["status"], status);
            assert_eq!(events[2]["payload"]["startedAt"], 10);
            assert_eq!(
                events[2]["payload"]["stepCallId"],
                events[3]["payload"]["stepCallId"]
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn live_observer_stops_at_suspend_missing_or_deadline() -> TestResult {
        let (_db, pool) = database().await?;
        for run_id in ["suspend", "missing", "deadline"] {
            let mut tx = pool.begin().await?;
            checkpoint(&mut tx, run_id, "running", Some("running")).await?;
            tx.commit().await?;
            let mut body = if run_id == "deadline" {
                let Read::Changed(initial) = read(&pool, WORKFLOW, run_id, PROJECT, None).await?
                else {
                    return Err("missing initial snapshot".into());
                };
                response(
                    mounted(&pool, run_id),
                    initial,
                    Instant::now() + POLL_DELAY * 2,
                    0,
                    true,
                    &HeaderMap::new(),
                )
                .into_body()
                .into_data_stream()
            } else {
                open(&pool, run_id).await
            };
            let first = body.next().await.ok_or("missing start")??;
            assert_eq!(types(&frames(&first)?), ["start", "step-start"]);
            if run_id == "suspend" {
                let mut tx = pool.begin().await?;
                checkpoint(&mut tx, run_id, "suspended", None).await?;
                tx.commit().await?;
            } else if run_id == "missing" {
                sqlx::query("DELETE FROM public.scarlett_workflow_runs WHERE workflow_name = $1 AND run_id = $2")
                    .bind(WORKFLOW).bind(run_id).execute(&pool).await?;
            }
            let end = timeout(TEST_TIMEOUT, body.next()).await?;
            if run_id == "deadline" {
                let cause = end
                    .ok_or("deadline must be a body error")?
                    .expect_err("no finish on timeout");
                assert!(cause.to_string().contains("time budget"), "{cause}");
            } else {
                assert!(
                    end.is_none(),
                    "suspension and deletion must not invent a finish"
                );
            }
            assert!(timeout(TEST_TIMEOUT, body.next()).await?.is_none());
        }
        let missing = observe_run(mounted(&pool, "missing"), &HeaderMap::new()).await;
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        Ok(())
    }
}
