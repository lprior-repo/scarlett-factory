use super::{Execution, MountedRun, StartError, StartMode};
use scarlett_runtime::pg::workflow_run_checkpoints::lock_workflow_run_checkpoint;
use crate::units::json_schema::matches_schema;
use chrono::Utc;
use scarlett_runtime::pg::workflow_run_checkpoints::RunWriteFence;
use scarlett_runtime::workflow::{journal, replay};
use serde_json::{Value, json};
use sqlx::PgPool;
use std::sync::LazyLock;
use tokio_util::task::{AbortOnDropHandle, LocalPoolHandle};

static OWNERS: LazyLock<LocalPoolHandle> = LazyLock::new(|| LocalPoolHandle::new(2));
pub(super) enum Driven {
    Settled(Execution, Result<Value, Value>, (i32, usize)),
    Suspended(Execution),
    Deferred,
}

pub(super) async fn run(
    services: &super::Services<'_>,
    execution: Execution,
    run: MountedRun<'_>,
    fence: RunWriteFence<'_>,
    digest: &str,
    input: Value,
    admission_body: &Value,
    mode: StartMode,
) -> Result<Driven, StartError> {
    let key = journal::RunKey {
        workflow: run.workflow_id,
        run: run.run_id,
        digest,
    };
    let records = journal::read(run.pool, key).await?;
    let expected = admitted(run.workflow, &input, admission_body);
    let first = records.first().ok_or_else(|| {
        StartError::StartState("Scarlett workflow journal is missing admitted record".to_owned())
    })?;
    if let Some(identity) = first.get("executionIdentity") {
        if super::recovery::admission_identity(services, run.project_id).as_ref() != Some(identity) {
            return Err(StartError::StartState("Scarlett workflow execution identity conflicts with caller".to_owned()));
        }
    }
    let mut comparable = first.clone();
    if let Some(record) = comparable.as_object_mut() {
        record.remove("executionIdentity");
    }
    if comparable != expected {
        return Err(StartError::StartState(
            "Scarlett workflow admitted record conflicts with run input or workflow".to_owned(),
        ));
    }
    let mut execution = execution;
    if mode != StartMode::New {
        super::timetravel::load_plan(run, &mut execution).await?;
    }
    let pool = run.pool.clone();
    let storage = services.storage.clone();
    let extensions = services.extensions.clone();
    let mut headers = services.headers.clone();
    if let Some(project) = run.project_id {
        headers.insert("x-scarlett-project", project.parse().map_err(|_| StartError::StartState("Invalid workflow project".into()))?);
    }
    if !headers.contains_key("host") {
        headers.insert("host", axum::http::HeaderValue::from_static("localhost"));
    }
    let workflow = run.workflow_id.to_owned();
    let id = run.run_id.to_owned();
    let digest = digest.to_owned();
    let owner = fence.owner_id.to_owned();
    let generation = fence.generation;
    let task = OWNERS.spawn_pinned(move || async move {
        let key = journal::RunKey {
            workflow: &workflow,
            run: &id,
            digest: &digest,
        };
        let fence = RunWriteFence {
            run_id: &id,
            owner_id: &owner,
            generation,
        };
        let services = super::Services { storage: &storage, extensions: &extensions, headers: &headers };
        drive(&services, execution, &pool, key, fence, input, &records, mode).await
    });
    AbortOnDropHandle::new(task).await.map_err(|cause| {
        StartError::Database(sqlx::Error::Protocol(format!(
            "Workflow owner stopped: {cause}"
        )))
    })?
}

async fn drive(
    services: &super::Services<'_>,
    mut execution: Execution,
    pool: &PgPool,
    key: journal::RunKey<'_>,
    fence: RunWriteFence<'_>,
    input: Value,
    records: &[Value],
    mode: StartMode,
) -> Result<Driven, StartError> {
    let (mut machine, state) = replay::restore(records).map_err(StartError::StartState)?;
    match state["status"].as_str() {
        Some("success" | "failed" | "canceled") => {
            return Err(StartError::StartState(
                "Scarlett workflow journal is already terminal".to_owned(),
            ));
        }
        Some("ready" | "in_flight") => {}
        _ => {
            return Err(StartError::StartState(
                "Scarlett workflow journal has invalid recovery state".to_owned(),
            ));
        }
    }

    let graph = records[0]["graph"]
        .as_array()
        .ok_or_else(|| StartError::StartState("Missing admitted graph".into()))?;
    let output_schema = &records[0]["pinnedDefinition"]["outputSchema"];
    let mut current = input;
    let mut sequence = i32::try_from(records.len()).map_err(|_| {
        StartError::StartState("Scarlett workflow journal sequence overflow".to_owned())
    })? + 1;
    let mut in_flight: Option<(usize, i64)> = None;
    let mut in_flight_date: Option<String> = None;
    for record in records.iter().skip(1) {
        match record["type"].as_str() {
            Some("started") => {
                let index = record["index"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| {
                        StartError::StartState(
                            "Scarlett workflow started record has invalid index".to_owned(),
                        )
                    })?;
                let started = record["startedAtMs"].as_i64().ok_or_else(|| {
                    StartError::StartState(
                        "Scarlett workflow started record is missing startedAtMs".to_owned(),
                    )
                })?;
                super::timetravel::restore_retained(&mut execution, &index.to_string());
                in_flight = Some((index, started));
                in_flight_date = record["date"].as_str().map(str::to_owned);
            }
            Some("progress") => {
                if record["index"].as_u64().is_some_and(|index| Some(index) < state["nextIndex"].as_u64())
                    && let Some(step) = record.get("step") {
                    super::graph::restore(&mut execution, record, step);
                }
            }
            Some("completed") => {
                let index = record["index"]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| {
                        StartError::StartState(
                            "Scarlett workflow completed record has invalid index".to_owned(),
                        )
                    })?;
                let output = record.get("output").cloned().ok_or_else(|| {
                    StartError::StartState(
                        "Scarlett workflow completed record is missing output".to_owned(),
                    )
                })?;
                let started_at = record["startedAtMs"].as_i64().ok_or_else(|| {
                    StartError::StartState(
                        "Scarlett workflow completed record is missing startedAtMs".to_owned(),
                    )
                })?;
                let ended_at = record["endedAtMs"].as_i64().ok_or_else(|| {
                    StartError::StartState(
                        "Scarlett workflow completed record is missing endedAtMs".to_owned(),
                    )
                })?;
                if super::timetravel::before_entry(
                    &mut execution, &graph[index], &mut current, &index.to_string(),
                ).is_none() {
                    super::timetravel::restore_retained(&mut execution, &index.to_string());
                    restore_entry(
                        &mut execution,
                        &graph[index],
                        &current,
                        &output,
                        started_at,
                        ended_at,
                    );
                }
                current = output;
                in_flight = None;
            }
            Some("failed") => {
                return Err(StartError::StartState(
                    "Scarlett workflow journal is already terminal".to_owned(),
                ));
            }
            _ => {
                return Err(StartError::StartState(
                    "Scarlett workflow journal contains malformed recovery event".to_owned(),
                ));
            }
        }
    }

    loop {
        let Some(index) = machine.next().map_err(StartError::StartState)? else {
            return Err(StartError::StartState("Missing active workflow operation".into()));
        };
        let pending = in_flight.filter(|(pending, _)| *pending == index);
        if in_flight.is_some() && pending.is_none() {
            return Err(StartError::StartState(
                "Scarlett workflow in-flight index conflicts with machine state".to_owned(),
            ));
        }
        let pending_date = if pending.is_some() { in_flight_date.take() } else { None };
        let now = Utc::now().timestamp_millis();
        let timer = matches!(graph[index]["type"].as_str(), Some("sleep" | "sleepUntil"));
        let retained = execution.replay.as_deref().is_some_and(|plan| {
            plan["retained"].get(index.to_string()).is_some()
        });
        let (entry, timer_date) = super::durable_timer::fixed_timer(&graph[index], pending_date.as_deref(), &current, &execution);
        if mode == StartMode::Recover && timer && !retained {
            let started_at = pending.map_or(now, |(_, started)| started);
            if let Some(wake) = super::durable_timer::wake_at(entry.as_ref(), started_at, now)
                .map_err(StartError::StartState)?
            {
                if pending.is_none() {
                    journal::append(
                        pool,
                        key,
                        fence,
                        sequence,
                        &started_event(index, now, timer_date.as_deref()),
                    )
                    .await?;
                    sequence += 1;
                }
                defer(pool, key, fence, wake).await?;
                return Ok(Driven::Deferred);
            }
        }
        let started_at = if let Some((_, started)) = pending {
            in_flight = None;
            started
        } else {
            let started = Utc::now().timestamp_millis();
            journal::append(
                pool,
                key,
                fence,
                sequence,
                &started_event(index, started, timer_date.as_deref()),
            )
            .await?;
            sequence += 1;
            started
        };
        let anchored = super::durable_timer::anchored_entry(entry.as_ref(), started_at, now)
            .map_err(StartError::StartState)?;
        let instance = index.to_string();
        let mut outcome = if let Some(output) = super::timetravel::before_entry(
            &mut execution, anchored.as_ref(), &mut current, &instance,
        ) {
            Ok(output)
        } else {
            let progress = super::graph::Progress::new(services, key, fence, records, index, sequence, mode);
            let result = progress.execute(&mut execution, entry.as_ref(), current, instance, started_at).await;
            sequence = progress.sequence();
            match result {
                Ok(value) => Ok(value),
                Err(super::graph::Stop::Failed(error)) => Err(error),
                Err(super::graph::Stop::Suspended) => return Ok(Driven::Suspended(execution)),
                Err(super::graph::Stop::Storage(error)) => return Err(error),
                Err(super::graph::Stop::Sleep(wake)) => {
                    defer(pool, key, fence, wake).await?;
                    return Ok(Driven::Deferred);
                }
            }
        };
        if index + 1 == graph.len()
            && let Ok(output) = &outcome
            && !matches_schema(output, output_schema)
        {
            outcome = Err(json!({"message":"Workflow result does not match outputSchema"}));
        }
        machine
            .complete(index, outcome.as_ref())
            .map_err(StartError::StartState)?;
        let ended = Utc::now().timestamp_millis();
        if machine.next().map_err(StartError::StartState)?.is_none() {
            return Ok(Driven::Settled(execution, outcome, (sequence, index)));
        }
        let output = outcome
            .map_err(|_| StartError::StartState("Failure routed to another operation".into()))?;
        journal::append(pool, key, fence, sequence, &json!({"type":"completed","index":index,"output":&output,"startedAtMs":started_at,"endedAtMs":ended})).await?;
        sequence += 1;
        current = output;
        if super::timetravel::stop_after(&execution, &index.to_string()) {
            return Ok(Driven::Suspended(execution));
        }
    }
}

fn started_event(index: usize, started: i64, date: Option<&str>) -> Value {
    let mut event = json!({"type":"started","index":index,"startedAtMs":started});
    if let Some(date) = date {
        event["date"] = json!(date);
    }
    event
}

async fn defer(
    pool: &PgPool,
    key: journal::RunKey<'_>,
    fence: RunWriteFence<'_>,
    wake_at: i64,
) -> Result<(), StartError> {
    let mut tx = pool.begin().await?;
    lock_workflow_run_checkpoint(&mut tx, key.workflow, key.run, Some(fence)).await?;
    let changed = sqlx::query(
        "UPDATE public.scarlett_workflow_runs
         SET header = jsonb_set(header, '{scarlettRecoveryAt}', to_jsonb($3::bigint), true),
             \"updatedAt\" = CURRENT_TIMESTAMP
         WHERE workflow_name = $1 AND run_id = $2 AND status = 'running'",
    )
    .bind(key.workflow)
    .bind(key.run)
    .bind(wake_at)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if changed != 1 {
        return Err(StartError::Database(sqlx::Error::RowNotFound));
    }
    tx.commit().await?;
    Ok(())
}
fn restore_entry(
    execution: &mut Execution,
    entry: &Value,
    input: &Value,
    output: &Value,
    started_at: i64,
    ended_at: i64,
) {
    let id = entry
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    if let Some(id) = id {
        if !execution.steps.contains_key(id) {
            execution.path.push(id.to_owned());
            execution.record_output(id, started_at, ended_at, input, output);
        }
    }
    if entry.get("type").and_then(Value::as_str) == Some("parallel") {
        if let (Some(children), Some(outputs)) = (
            entry.get("steps").and_then(Value::as_array),
            output.as_object(),
        ) {
            for child in children {
                let child_id = child
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("parallel");
                if let Some(child_output) = outputs.get(child_id) {
                    restore_entry(execution, child, input, child_output, started_at, ended_at);
                }
            }
        }
    }
}

pub(super) fn admitted(workflow: &Value, input: &Value, body: &Value) -> Value {
    let mut pinned = serde_json::Map::new();
    for field in [
        "id",
        "inputSchema",
        "outputSchema",
        "stateSchema",
        "requestContextSchema",
    ] {
        if let Some(value) = workflow.get(field) {
            pinned.insert(field.to_owned(), value.clone());
        }
    }
    if let Some(engine) = workflow
        .get("metadata")
        .and_then(Value::as_object)
        .and_then(|m| m.get("scarlettEngine"))
    {
        pinned.insert("metadata".to_owned(), json!({"scarlettEngine": engine}));
    }
    json!({"type":"admitted","version":"scarlett-v1","graph":workflow.get("graph").and_then(Value::as_array).cloned().unwrap_or_default(),"pinnedDefinition":pinned,"input":input,"initialState":body.get("initialState").cloned().unwrap_or(Value::Null),"requestContext":body.get("requestContext").cloned().unwrap_or(Value::Null),"resourceId":body.get("resourceId").cloned().unwrap_or(Value::Null)})
}

pub(super) fn terminal(index: usize, result: &Value) -> Value {
    if result["status"] == "success" {
        json!({"type":"completed","index":index,"output":result["result"]})
    } else {
        json!({"type":"failed","index":index,"error":result["error"]})
    }
}
