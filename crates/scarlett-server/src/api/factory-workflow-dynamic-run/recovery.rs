use super::{MountedRun, Services};
use crate::units::ProjectReads;
use axum::http::{Extensions, HeaderMap};
use chrono::Utc;
use scarlett_core::workflows::engine;
use scarlett_runtime::pg::workflow_run_checkpoints::lock_workflow_run_checkpoint;
use serde_json::{Map, Value, json};
use sqlx::Row;
use tokio::{
    task::JoinSet,
    time::{Duration, sleep},
};

const MAX_WORKERS: usize = 8;
const SCAN_INTERVAL: Duration = Duration::from_secs(5);
const MAX_RECOVERY_FAILURES: i64 = 3;
const RECOVERY_AT: &str = "scarlettRecoveryAt";
const RECOVERY_FAILURES: &str = "scarlettRecoveryFailures";

pub(crate) async fn supervise(storage: ProjectReads, mut stop: tokio::sync::watch::Receiver<bool>) {
    let mut workers = JoinSet::new();
    let mut cursor = None;
    loop {
        if *stop.borrow() {
            break;
        }
        fill_workers(&storage, &mut workers, &mut stop, &mut cursor).await;
        tokio::select! {
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() { break; }
            }
            _ = sleep(SCAN_INTERVAL) => {}
        }
        while let Some(result) = workers.try_join_next() {
            match result {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::warn!(%error, "workflow recovery worker failed");
                }
                Err(error) => {
                    tracing::warn!(%error, "workflow recovery worker join failed");
                }
            }
        }
    }
    while let Some(result) = workers.join_next().await {
        match result {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                tracing::warn!(%error, "workflow recovery worker failed during shutdown")
            }
            Err(error) => {
                tracing::warn!(%error, "workflow recovery worker join failed during shutdown")
            }
        }
    }
}

async fn fill_workers(
    storage: &ProjectReads,
    workers: &mut JoinSet<Result<(), String>>,
    stop: &mut tokio::sync::watch::Receiver<bool>,
    cursor: &mut Option<(String, String)>,
) {
    while workers.len() < MAX_WORKERS && !*stop.borrow() {
        let remaining = MAX_WORKERS.saturating_sub(workers.len());
        let rows = match scan(storage, cursor.as_ref(), remaining as i64).await {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(%error, "workflow recovery scan failed");
                return;
            }
        };
        if rows.is_empty() {
            *cursor = None;
            return;
        }
        let reached_end = rows.len() < remaining;
        for (workflow_id, run_id) in rows {
            if *stop.borrow() || workers.len() >= MAX_WORKERS {
                break;
            }
            *cursor = Some((workflow_id.clone(), run_id.clone()));
            let child_storage = storage.clone();
            let worker_workflow_id = workflow_id.clone();
            let worker_run_id = run_id.clone();
            workers.spawn(async move {
                match recover_one(&child_storage, &worker_workflow_id, &worker_run_id).await {
                    Ok(()) => Ok(()),
                    Err(error) => Err(format!(
                        "workflow {worker_workflow_id}/{worker_run_id}: {error}"
                    )),
                }
            });
        }
        if reached_end {
            *cursor = None;
            return;
        }
        if *stop.borrow() || workers.len() >= MAX_WORKERS {
            return;
        }
    }
}

async fn scan(
    storage: &ProjectReads,
    cursor: Option<&(String, String)>,
    limit: i64,
) -> Result<Vec<(String, String)>, sqlx::Error> {
    let now = Utc::now().timestamp_millis();
    let rows = sqlx::query(
        "SELECT r.workflow_name, r.run_id
         FROM public.scarlett_workflow_runs r
         JOIN public.scarlett_workflow_engine_events e
           ON e.workflow_name = r.workflow_name AND e.run_id = r.run_id AND e.seq = 1
         LEFT JOIN public.scarlett_workflow_run_owners o ON o.\"runId\" = r.run_id
         WHERE r.status IN ('running', 'waiting')
            AND r.header->>'scarlettEngine' = 'scarlett-v1'
            AND r.header->>'scarlettDigest' IS NOT NULL
            AND r.project_id IS NOT NULL AND r.project_id <> ''
            AND e.digest = r.header->>'scarlettDigest'
            AND (o.\"runId\" IS NULL OR o.\"leaseExpiresAt\" IS NULL OR o.\"leaseExpiresAt\" <= $1)
           AND (r.header->>'scarlettRecoveryAt' IS NULL
             OR r.header->>'scarlettRecoveryAt' !~ '^[0-9]+$'
             OR (r.header->>'scarlettRecoveryAt')::bigint <= $1)
           AND ($2::text IS NULL OR (r.workflow_name, r.run_id) > ($2, $3))
         ORDER BY r.workflow_name, r.run_id
         LIMIT $4",
    )
    .bind(now)
    .bind(cursor.map(|value| value.0.as_str()))
    .bind(cursor.map(|value| value.1.as_str()))
    .bind(limit)
    .fetch_all(&storage.pool)
    .await?;
    rows.into_iter()
        .map(|row| Ok((row.try_get("workflow_name")?, row.try_get("run_id")?)))
        .collect()
}

pub(in crate::units) async fn recover_one(
    storage: &ProjectReads,
    workflow_id: &str,
    run_id: &str,
) -> Result<(), String> {
    match attempt(storage, workflow_id, run_id).await {
        Ok(()) => Ok(()),
        Err(error) => {
            if let Err(write) = record_failure(storage, workflow_id, run_id, &error).await {
                tracing::warn!(%write, "workflow recovery failure was not recorded");
            }
            Err(error)
        }
    }
}

pub(super) async fn attempt(
    storage: &ProjectReads,
    workflow_id: &str,
    run_id: &str,
) -> Result<(), String> {
    let now = Utc::now().timestamp_millis();
    let row = sqlx::query(
        "SELECT r.header, r.project_id, e.record, e.digest
         FROM public.scarlett_workflow_runs r
         JOIN public.scarlett_workflow_engine_events e
           ON e.workflow_name = r.workflow_name AND e.run_id = r.run_id AND e.seq = 1
         LEFT JOIN public.scarlett_workflow_run_owners o ON o.\"runId\" = r.run_id
         WHERE r.workflow_name = $1 AND r.run_id = $2 AND r.status IN ('running', 'waiting')
            AND r.header->>'scarlettEngine' = 'scarlett-v1'
           AND r.header->>'scarlettDigest' IS NOT NULL
           AND r.project_id IS NOT NULL AND r.project_id <> ''
           AND e.digest = r.header->>'scarlettDigest'
           AND (o.\"runId\" IS NULL OR o.\"leaseExpiresAt\" IS NULL OR o.\"leaseExpiresAt\" <= $3)
           AND (r.header->>'scarlettRecoveryAt' IS NULL
             OR r.header->>'scarlettRecoveryAt' !~ '^[0-9]+$'
             OR (r.header->>'scarlettRecoveryAt')::bigint <= $3)",
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(now)
    .fetch_optional(&storage.pool)
    .await
    .map_err(|_| "workflow recovery admission lookup failed".to_owned())?;
    let Some(row) = row else {
        return Ok(());
    };
    let header: Value = row
        .try_get("header")
        .map_err(|_| "invalid workflow header".to_owned())?;
    let admission: Value = row
        .try_get("record")
        .map_err(|_| "invalid workflow admission".to_owned())?;
    let digest: String = row
        .try_get("digest")
        .map_err(|_| "invalid workflow digest".to_owned())?;
    let project_id: String = row
        .try_get("project_id")
        .map_err(|_| "invalid workflow project scope".to_owned())?;
    if admission.get("type").and_then(Value::as_str) != Some("admitted")
        || admission.get("version").and_then(Value::as_str) != Some("scarlett-v1")
        || header.get("scarlettDigest").and_then(Value::as_str) != Some(digest.as_str())
    {
        return Err("workflow admission does not match its pin".to_owned());
    }
    let graph = admission
        .get("graph")
        .and_then(Value::as_array)
        .ok_or_else(|| "workflow admission graph is invalid".to_owned())?;
    let mut pinned = admission
        .get("pinnedDefinition")
        .and_then(Value::as_object)
        .ok_or_else(|| "workflow pinned definition is invalid".to_owned())?
        .clone();
    pinned.insert("graph".to_owned(), Value::Array(graph.clone()));
    let workflow = Value::Object(pinned);
    if workflow["id"] != workflow_id
        || engine::fingerprint(&workflow).map_err(|_| "workflow fingerprint failed".to_owned())?
            != digest
    {
        return Err("workflow does not match its pin".to_owned());
    }
    let input = admission
        .get("input")
        .cloned()
        .ok_or_else(|| "workflow admission input is missing".to_owned())?;
    let mut body = Map::new();
    body.insert("inputData".to_owned(), input);
    for field in ["initialState", "requestContext", "resourceId"] {
        if let Some(value) = admission.get(field).filter(|value| !value.is_null()) {
            body.insert(field.to_owned(), value.clone());
        }
    }
    let headers = HeaderMap::new();
    let extensions = Extensions::new();
    let services = Services {
        storage,
        extensions: &extensions,
        headers: &headers,
    };
    let run = MountedRun {
        pool: &storage.pool,
        workflow_id,
        workflow: &workflow,
        run_id,
        project_id: Some(&project_id),
    };
    let body = Value::Object(body);
    super::recover(&services, run, &body)
        .await
        .map(|_| ())
        .map_err(|_| "workflow recovery execution failed".to_owned())
}

pub(super) async fn record_failure(
    storage: &ProjectReads,
    workflow_id: &str,
    run_id: &str,
    message: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = storage.pool.begin().await?;
    lock_workflow_run_checkpoint(&mut tx, workflow_id, run_id, None)
        .await
        .map_err(|error| {
            sqlx::Error::Protocol(format!("workflow recovery failure lock failed: {error}"))
        })?;
    let row = sqlx::query(
        "SELECT header FROM public.scarlett_workflow_runs
         WHERE workflow_name = $1 AND run_id = $2 AND status = 'running'
           AND NOT EXISTS (
               SELECT 1 FROM public.scarlett_workflow_run_owners o
               WHERE o.\"runId\" = $2
                 AND o.\"leaseExpiresAt\" IS NOT NULL
                 AND o.\"leaseExpiresAt\" > (EXTRACT(EPOCH FROM clock_timestamp()) * 1000)::bigint
           )
         FOR UPDATE",
    )
    .bind(workflow_id)
    .bind(run_id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else {
        tx.rollback().await?;
        return Ok(());
    };
    let mut header: Value = row.try_get("header")?;
    let failures = header
        .get(RECOVERY_FAILURES)
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .saturating_add(1);
    let object = header
        .as_object_mut()
        .ok_or_else(|| sqlx::Error::Protocol("workflow header is not an object".to_owned()))?;
    object.insert(RECOVERY_FAILURES.to_owned(), json!(failures));
    object.remove(RECOVERY_AT);
    let status = if failures >= MAX_RECOVERY_FAILURES {
        object.insert("status".to_owned(), json!("failed"));
        object.insert(
            "error".to_owned(),
            json!({"message":format!("Workflow recovery failed after {failures} attempts: {message}")}),
        );
        "failed"
    } else {
        "running"
    };
    sqlx::query(
        "UPDATE public.scarlett_workflow_runs
         SET status = $3, header = $4, \"updatedAt\" = CURRENT_TIMESTAMP
         WHERE workflow_name = $1 AND run_id = $2",
    )
    .bind(workflow_id)
    .bind(run_id)
    .bind(status)
    .bind(sqlx::types::Json(&header))
    .execute(&mut *tx)
    .await?;
    if status == "failed" {
        sqlx::query(
            "UPDATE public.scarlett_workflow_snapshot
             SET snapshot = jsonb_set(snapshot, '{status}', '\"failed\"'::jsonb, true),
                 \"updatedAt\" = CURRENT_TIMESTAMP
             WHERE workflow_name = $1 AND run_id = $2",
        )
        .bind(workflow_id)
        .bind(run_id)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}
