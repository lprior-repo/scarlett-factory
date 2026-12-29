use super::{Execution, MountedRun, StartError};
use crate::units::factory_json_schema::matches_schema;
use chrono::Utc;
use scarlett_runtime::pg::workflow_run_checkpoints::RunWriteFence;
use scarlett_runtime::workflow::{journal, native::Machine, replay};
use serde_json::{Value, json};

pub(super) async fn run(
    execution: &mut Execution<'_>,
    run: MountedRun<'_>,
    fence: RunWriteFence<'_>,
    digest: &str,
    input: Value,
    body: &Value,
) -> Result<(Result<Value, Value>, i32), StartError> {
    let graph = run
        .workflow
        .get("graph")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            StartError::StartState("Scarlett workflow graph must be an array".to_owned())
        })?;
    let key = journal::RunKey {
        workflow: run.workflow_id,
        run: run.run_id,
        digest,
    };
    let records = journal::read(run.pool, key).await?;
    let mut expected = admitted(run.workflow, &input, body);
    let first = records.first().ok_or_else(|| {
        StartError::StartState("Scarlett workflow journal is missing admitted record".to_owned())
    })?;
    let mut admission_matches = first == &expected;
    if !admission_matches && first.get("pinnedDefinition").is_none() {
        if let Some(object) = expected.as_object_mut() {
            object.remove("pinnedDefinition");
            admission_matches = first == &expected;
        }
    }
    if !admission_matches {
        return Err(StartError::StartState(
            "Scarlett workflow admitted record conflicts with run input or workflow".to_owned(),
        ));
    }
    let state = replay::inspect(&records).map_err(StartError::StartState)?;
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

    let mut machine = Machine::start(graph).map_err(StartError::StartState)?;
    let mut current = input;
    let mut sequence = i32::try_from(records.len()).map_err(|_| {
        StartError::StartState("Scarlett workflow journal sequence overflow".to_owned())
    })? + 1;
    let mut in_flight: Option<(usize, i64)> = None;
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
                in_flight = Some((index, started));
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
                let step_input = current.clone();
                machine.complete(index).map_err(StartError::StartState)?;
                current = output.clone();
                if let Some(entry) = graph.get(index) {
                    restore_entry(execution, entry, &step_input, &output, started_at, ended_at);
                }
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
            return Ok((Ok(current), sequence));
        };
        let started_at = if let Some((pending, started)) = in_flight.take() {
            if pending != index {
                return Err(StartError::StartState(
                    "Scarlett workflow in-flight index conflicts with machine state".to_owned(),
                ));
            }
            started
        } else {
            let started = Utc::now().timestamp_millis();
            journal::append(
                run.pool,
                key,
                fence,
                sequence,
                &json!({"type":"started","index":index,"startedAtMs":started}),
            )
            .await?;
            sequence += 1;
            started
        };
        let now = Utc::now().timestamp_millis();
        let anchored = super::durable_timer::anchored_entry(&graph[index], started_at, now)
            .map_err(StartError::StartState)?;
        match execution.run_entry(anchored.as_ref(), current).await {
            Ok(output) => {
                machine.complete(index).map_err(StartError::StartState)?;
                let ended = Utc::now().timestamp_millis();
                if machine.next().map_err(StartError::StartState)?.is_none()
                    && !matches_schema(
                        &output,
                        run.workflow.get("outputSchema").unwrap_or(&Value::Null),
                    )
                {
                    return Ok((
                        Err(json!({"message":"Workflow result does not match outputSchema"})),
                        sequence,
                    ));
                }
                if machine.next().map_err(StartError::StartState)?.is_none() {
                    return Ok((Ok(output), sequence));
                }
                journal::append(run.pool, key, fence, sequence, &json!({"type":"completed","index":index,"output":&output,"startedAtMs":started_at,"endedAtMs":ended})).await?;
                sequence += 1;
                current = output;
            }
            Err(error) => return Ok((Err(error), sequence)),
        }
    }
}

fn restore_entry(
    execution: &mut Execution<'_>,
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
        execution.path.push(id.to_owned());
        execution.step_results.insert(id.to_owned(), output.clone());
        execution.steps.insert(id.to_owned(), json!({"startedAt": started_at, "endedAt": ended_at, "status":"success", "input": input, "output": output}));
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

pub(super) fn terminal(sequence: i32, result: &Value) -> Value {
    let index = (sequence - 3) / 2;
    if result["status"] == "success" {
        json!({"type":"completed","index":index,"output":result["result"]})
    } else {
        json!({"type":"failed","index":index,"error":result["error"]})
    }
}
