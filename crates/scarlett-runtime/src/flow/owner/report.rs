use scarlett_flow::engine::{Proposal, Status};
use scarlett_flow::graph::{Graph, NodeId, Rule};
use scarlett_flow::{Command, Event, Record, State, check, limits, owed, replay};
use serde_json::{Value, json};
use sqlx::{
    PgPool, Row,
    postgres::{PgRow, Postgres},
};
use uuid::Uuid;

mod descendants;
mod ordered_records;
mod progress;
mod questions;
mod tools;

use super::{ENGINE_VERSION, wire};
use crate::flow::{
    steps::results,
    store::{codec, rejections},
};

fn invalid() -> sqlx::Error {
    sqlx::Error::Protocol("invalid workflow history".into())
}

fn set_field(report: &mut Value, key: &str, value: Value) {
    if report.is_null() {
        *report = Value::Object(Default::default());
    }
    assert!(report.is_object());
    if let Some(object) = report.as_object_mut() {
        object.insert(String::from(key), value);
    }
}

pub async fn inspect(pool: &PgPool, project: &str, run: Uuid) -> Result<Value, sqlx::Error> {
    inspect_execution(pool, project, run, None).await
}

pub async fn inspect_execution(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    requested: Option<i32>,
) -> Result<Value, sqlx::Error> {
    let mut report = inspect_single(pool, project, run, requested).await?;
    descendants::attach(pool, project, run, &mut report).await?;
    if requested.is_none() {
        attach_prior_failures(pool, project, run, &mut report).await?;
    }
    Ok(report)
}

async fn attach_prior_failures(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    report: &mut Value,
) -> Result<(), sqlx::Error> {
    let Some(execution) = report.get("execution").and_then(Value::as_i64) else { return Ok(()) };
    if execution < 0 || usize::try_from(execution).map_err(|_| invalid())? >= limits::MAX_EXECUTIONS {
        return Err(invalid());
    }
    let Some(current) = report.get_mut("step_failures").and_then(Value::as_array_mut) else { return Ok(()) };
    let mut failures = Vec::new();
    let mut bytes = 0usize;
    for previous in 0..i32::try_from(execution).map_err(|_| invalid())? {
        let mut detail = inspect_single(pool, project, run, Some(previous)).await?;
        descendants::attach(pool, project, run, &mut detail).await?;
        let entries = detail.get_mut("step_failures").and_then(Value::as_array_mut).ok_or_else(invalid)?;
        for mut entry in entries.drain(..) {
            set_field(&mut entry, "execution", json!(previous));
            bytes = bytes.checked_add(serde_json::to_vec(&entry).map_err(|_| invalid())?.len()).ok_or_else(invalid)?;
            if bytes > limits::MAX_LOG_BYTES || failures.len() >= limits::MAX_LOG_RECORDS { return Err(invalid()); }
            failures.push(entry);
        }
    }
    if failures.len().checked_add(current.len()).ok_or_else(invalid)? > limits::MAX_LOG_RECORDS { return Err(invalid()); }
    failures.append(current);
    *current = failures;
    Ok(())
}

async fn inspect_single(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    requested: Option<i32>,
) -> Result<Value, sqlx::Error> {
    if project.len() > limits::MAX_WORKFLOW_BYTES {
        return Err(invalid());
    }
    let mut tx = begin_read_tx(pool).await?;
    let row = fetch_run_row(&mut tx, project, run).await?;
    let current: i32 = row.try_get("execution")?;
    let execution = match requested {
        Some(requested) => requested,
        None => current,
    };
    if !(0..=current).contains(&execution) {
        return Err(sqlx::Error::RowNotFound);
    }
    assert!(execution >= 0);
    assert!(execution <= current);
    let version: i32 = row.try_get("engine_version")?;
    let status: &str = row.try_get("status")?;
    if status.is_empty() || status.len() > limits::MAX_WORKFLOW_BYTES {
        return Err(invalid());
    }
    let summaries = fetch_summaries(&mut tx, project, run).await?;
    let (total, selected, executions) = summarize_executions(summaries, execution, current, status)?;
    let (length, bytes, cost) = select_current(&row, execution, current, selected)?;
    let mut report = build_base_report(
        &row, project, run, version, execution, current, status, total, cost, executions, length,
    )?;
    if version != ENGINE_VERSION {
        tx.commit().await?;
        set_field(&mut report, "history_error", json!("unsupported_version"));
        return Ok(report);
    }
    let skill_homes: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT m.skills_home FROM flow.model_receipt m JOIN flow.run r USING (run_id)
         WHERE r.project_id=$1 AND r.run_id=$2 AND m.execution=$3 AND m.skills_home IS NOT NULL
         ORDER BY m.skills_home LIMIT 64"
    ).bind(project).bind(run).bind(execution).fetch_all(&mut *tx).await?;
    set_field(&mut report, "skills_homes", json!(skill_homes));
    let paused: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM flow.hold h JOIN flow.run r USING (run_id)
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.execution = $3 AND h.reason = 'paused')",
    )
    .bind(project)
    .bind(run)
    .bind(execution)
    .fetch_one(&mut *tx)
    .await?;
    set_field(&mut report, "paused", json!(paused));
    let steers: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM flow.run_signal s JOIN flow.run r USING (run_id)
         WHERE r.project_id = $1 AND r.run_id = $2 AND s.kind = 'steer' AND s.execution = $3",
    )
    .bind(project)
    .bind(run)
    .bind(execution)
    .fetch_one(&mut *tx)
    .await?;
    set_field(&mut report, "recorded_steering_count", json!(steers));
    let interventions: Option<i64> = sqlx::query_scalar(
        "SELECT CASE WHEN r.intervention_audit_enabled THEN
            (SELECT count(*) FROM flow.intervention_audit a
             WHERE a.project_id = r.project_id AND a.run_id = r.run_id
               AND NOT a.system_actor)
         ELSE NULL END FROM flow.run r WHERE r.project_id = $1 AND r.run_id = $2",
    )
    .bind(project)
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    set_field(&mut report, "human_intervention_count", json!(interventions));
    let work_provenance = match interventions {
        Some(0) => "no_recorded_human_intervention",
        Some(_) => "human_assisted",
        None => "unknown",
    };
    set_field(&mut report, "work_provenance", json!(work_provenance));
    let frames = fetch_frames(&mut tx, project, run, execution, bytes).await?;
    let workspaces = workspace_records(&mut tx, project, run, execution).await?;
    set_field(&mut report, "workspace_records", Value::Array(workspaces));
    let pending = if execution == current && matches!(status, "running" | "waiting-budget") {
        questions::pending(&mut tx, project, run, execution).await?
    } else {
        questions::Pending::new()
    };
    let rejected = rejections::list(&mut tx, run).await?;
    let external = ordered_records::load(&mut tx, project, run, execution).await?;
    let frame_times = frames.iter().map(|frame| frame.try_get("recorded_at")).collect::<Result<Vec<chrono::DateTime<chrono::Utc>>, _>>()?;
    tx.commit().await?;
    attach_result(&mut report, &row, execution, current)?;
    let mut merged = merge_projection(report, projection(&row, frames, length, bytes, &pending))?;
    if let Some(timeline) = merged.get("timeline").and_then(Value::as_array) {
        let active = execution == current && matches!(status, "running" | "waiting-budget");
        let ordered = ordered_records::project(timeline, &frame_times, external, active)?;
        set_field(&mut merged, "ordered_records", Value::Array(ordered));
    }
    let dropped = rejected.dropped;
    let listed: Value = rejected
        .rows
        .into_iter()
        .map(|(key, reason)| {
            let shown = json!(key);
            let shown = if results::safe(&shown) {
                shown
            } else {
                json!("[redacted]")
            };
            json!({"key": shown, "reason": reason})
        })
        .collect();
    merged.as_object_mut().ok_or_else(invalid)?.extend([
        (String::from("rejections"), listed),
        (String::from("rejections_dropped"), json!(dropped)),
    ]);
    Ok(merged)
}

async fn begin_read_tx(pool: &PgPool) -> Result<sqlx::Transaction<'_, Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn fetch_run_row(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<PgRow, sqlx::Error> {
    let row = sqlx::query(
        "SELECT r.engine_version, r.execution, r.next_seq, r.log_bytes, r.status,
                CASE WHEN octet_length(r.result) > $3::bigint THEN ''::bytea ELSE r.result END AS result,
                encode(r.graph_digest, 'hex') AS digest,
                CASE WHEN sha256(g.body) = r.graph_digest THEN g.body END AS graph,
                CASE WHEN r.finished_at IS NOT NULL THEN
                    GREATEST(0, floor(extract(epoch FROM (r.finished_at - r.created_at)) * 1000))::bigint
                END AS elapsed_ms
         FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest
         WHERE r.project_id = $1 AND r.run_id = $2",
    )
    .bind(project)
    .bind(run)
    .bind(i64::try_from(limits::MAX_LOG_BYTES).map_err(|_| invalid())?)
    .fetch_one(&mut **tx)
    .await?;
    assert!(row.len() > 0);
    assert!(row.len() <= 9);
    Ok(row)
}

async fn fetch_summaries(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
) -> Result<Vec<(i32, i64, i64, i64)>, sqlx::Error> {
    let summaries = sqlx::query_as::<_, (i32, i64, i64, i64)>(
        "SELECT t.execution, sum(t.count)::bigint, sum(octet_length(t.body))::bigint,
                sum(COALESCE(t.settled_microusd, t.reserved_microusd))::bigint
         FROM flow.record t JOIN flow.run r USING (run_id)
         WHERE r.project_id=$1 AND r.run_id=$2 AND t.execution BETWEEN 0 AND r.execution
         GROUP BY t.execution ORDER BY t.execution LIMIT 32",
    )
    .bind(project)
    .bind(run)
    .fetch_all(&mut **tx)
    .await?;
    assert!(summaries.len() <= 32);
    assert!(summaries.len() <= limits::MAX_EXECUTIONS);
    Ok(summaries)
}

async fn fetch_frames(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    execution: i32,
    bytes: i64,
) -> Result<Vec<PgRow>, sqlx::Error> {
    let cap = i64::try_from(limits::MAX_LOG_BYTES).map_err(|_| invalid())?;
    assert!(cap > 0);
    let bound = bytes.min(cap);
    assert!(bound <= cap);
    let frames = sqlx::query(
        "SELECT t.first_seq, t.count, t.recorded_at, t.recorded_at::text AS at,
                COALESCE(t.settled_microusd, t.reserved_microusd) AS reserved_microusd,
                CASE WHEN sum(octet_length(t.body)) OVER (ORDER BY t.first_seq) <= $4
                     THEN t.body END AS body
         FROM flow.record t JOIN flow.run r USING (run_id)
         WHERE r.project_id = $1 AND r.run_id = $2 AND t.execution=$3 ORDER BY t.first_seq LIMIT 100001",
    )
    .bind(project)
    .bind(run)
    .bind(execution)
    .bind(bound)
    .fetch_all(&mut **tx)
    .await?;
    Ok(frames)
}

fn summarize_executions(
    summaries: Vec<(i32, i64, i64, i64)>,
    execution: i32,
    current: i32,
    status: &str,
) -> Result<(i64, Option<(i64, i64, i64)>, Vec<Value>), sqlx::Error> {
    assert!(summaries.len() <= 32);
    assert!(summaries.len() <= limits::MAX_EXECUTIONS);
    let mut total = 0_i64;
    let mut selected = None;
    let mut executions = Vec::with_capacity(summaries.len());
    for (id, count, size, cost) in summaries {
        total = total.checked_add(cost).ok_or_else(invalid)?;
        if id == execution {
            selected = Some((count, size, cost));
        }
        let execution_status = if id != current { "restarted" } else if status == "success" { "finished" } else { status };
        executions.push(json!({"execution":id,"records":count,"cost_microusd":cost,"status":execution_status}));
    }
    assert!(executions.len() <= 32);
    assert!(executions.len() <= limits::MAX_EXECUTIONS);
    Ok((total, selected, executions))
}

async fn workspace_records(
    tx: &mut sqlx::Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    execution: i32,
) -> Result<Vec<Value>, sqlx::Error> {
    let prefix = format!("scope:{execution}:%");
    let rows: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT i.body FROM flow.inbox i JOIN flow.run r USING (run_id)
         WHERE r.project_id=$1 AND r.run_id=$2 AND i.applied_at IS NOT NULL
           AND i.dedupe_key LIKE $3 AND i.dedupe_key NOT LIKE '%:lost'
         ORDER BY i.inbox_id LIMIT 1025",
    ).bind(project).bind(run).bind(prefix).fetch_all(&mut **tx).await?;
    if rows.len() > 1024 { return Err(invalid()); }
    let mut records = Vec::new();
    for body in rows {
        let text = codec::unpack(&body)?;
        let value: Value = serde_json::from_str(&text).map_err(|_| invalid())?;
        if value.get("state").and_then(Value::as_str) == Some("acquired") {
            let workspace = value.get("sandbox_ref").and_then(Value::as_str).ok_or_else(invalid)?;
            records.push(json!({"execution": execution, "scope": value["scope"], "workspace": workspace}));
        }
    }
    Ok(records)
}

fn select_current(
    row: &PgRow,
    execution: i32,
    current: i32,
    selected: Option<(i64, i64, i64)>,
) -> Result<(i64, i64, i64), sqlx::Error> {
    if execution == current {
        let length: i64 = row.try_get("next_seq")?;
        let bytes: i64 = row.try_get("log_bytes")?;
        let cost = selected.map_or(0, |(_, _, cost)| cost);
        return Ok((length, bytes, cost));
    }
    let (length, bytes, cost) = selected.ok_or_else(invalid)?;
    Ok((length, bytes, cost))
}

fn build_base_report(
    row: &PgRow,
    project: &str,
    run: Uuid,
    version: i32,
    execution: i32,
    current: i32,
    status: &str,
    total: i64,
    cost: i64,
    executions: Vec<Value>,
    length: i64,
) -> Result<Value, sqlx::Error> {
    let digest: &str = row.try_get("digest")?;
    if digest.is_empty() || digest.len() > limits::MAX_WORKFLOW_BYTES {
        return Err(invalid());
    }
    let report = json!({
        "run_id": run.to_string(), "project": project, "engine_version": version,
        "execution": execution, "current_execution": current, "status": status, "digest": digest,
        "cost_microusd": total, "execution_cost_microusd":cost, "executions":executions, "next_seq": length,
        "elapsed_ms": row.try_get::<Option<i64>, _>("elapsed_ms")?,
        "questions": []
    });
    assert!(report.is_object());
    assert!(report["executions"].is_array());
    Ok(report)
}

fn attach_result(
    report: &mut Value,
    row: &PgRow,
    execution: i32,
    current: i32,
) -> Result<(), sqlx::Error> {
    if execution != current {
        return Ok(());
    }
    if let Some(bytes) = row.try_get::<Option<&[u8]>, _>("result")? {
        if let Some(value) = decode_result(bytes) {
            set_field(report, "result", value);
            return Ok(());
        }
        set_field(report, "result_error", json!("invalid_result"));
    }
    Ok(())
}

fn decode_result(bytes: &[u8]) -> Option<Value> {
    if bytes.is_empty() || bytes.len() > limits::MAX_LOG_BYTES {
        return None;
    }
    let text = match codec::unpack(bytes) {
        Ok(text) => text,
        Err(_) => return None,
    };
    if text.is_empty() || text.len() > limits::MAX_LOG_BYTES {
        return None;
    }
    let value = match serde_json::from_str::<Value>(&text) {
        Ok(value) => value,
        Err(_) => return None,
    };
    results::safe(&value).then_some(value)
}

fn merge_projection(
    mut report: Value,
    projection: Result<Value, sqlx::Error>,
) -> Result<Value, sqlx::Error> {
    match projection {
        Ok(Value::Object(fields)) => {
            assert!(fields.len() <= limits::MAX_LOG_RECORDS);
            assert!(fields.len() > 0);
            report.as_object_mut().ok_or_else(invalid)?.extend(fields);
            Ok(report)
        }
        Err(sqlx::Error::Protocol(_)) => {
            set_field(&mut report, "history_error", json!("invalid_history"));
            Ok(report)
        }
        Err(error) => Err(error),
        _ => Err(invalid()),
    }
}

fn projection(
    row: &PgRow,
    frames: Vec<PgRow>,
    length: i64,
    expected_bytes: i64,
    pending: &questions::Pending,
) -> Result<Value, sqlx::Error> {
    let bytes = row
        .try_get::<Option<&[u8]>, _>("graph")?
        .ok_or_else(invalid)?;
    if bytes.is_empty() || bytes.len() > limits::MAX_WORKFLOW_BYTES {
        return Err(invalid());
    }
    let graph =
        check(serde_json::from_slice(bytes).map_err(|_| invalid())?).map_err(|_| invalid())?;
    let length = usize::try_from(length).map_err(|_| invalid())?;
    if length > limits::MAX_LOG_RECORDS
        || frames.len() > limits::MAX_LOG_RECORDS
        || expected_bytes < 0
    {
        return Err(invalid());
    }
    let (log, timeline, total) = decode_frames(frames, length)?;
    let total_i64 = i64::try_from(total).map_err(|_| invalid())?;
    if log.len() != length || total_i64 != expected_bytes {
        return Err(invalid());
    }
    let state = replay(graph, &log).map_err(|_| invalid())?;
    if state.unverified().next().is_some() {
        return Err(invalid());
    }
    let commands = owed(&state);
    let finished = state.finished();
    let questions = questions::project(state.live().graph(), &commands, pending);
    let (active, never_ran) = activity(&state, &log, commands)?;
    let outcomes = outcome_values(&state)?;
    let failures = failure_values(&state, &log)?;
    let mut report = json!({"errors": state.errors(), "execution_finished": finished});
    assert!(report.is_object());
    assert!(report["errors"].is_array());
    set_field(&mut report, "questions", Value::Array(questions));
    set_field(&mut report, "active", Value::Array(active));
    set_field(&mut report, "never_ran", Value::Array(never_ran));
    set_field(&mut report, "timeline", Value::Array(timeline));
    set_field(&mut report, "outcomes", Value::Array(outcomes));
    set_field(&mut report, "step_failures", Value::Array(failures));
    Ok(report)
}

fn failure_values(state: &State, log: &[Record]) -> Result<Vec<Value>, sqlx::Error> {
    let mut failures = Vec::new();
    for record in log {
        let Record::Host(Event::Finished { firing, attempt, outcome }) = record else { continue };
        let node = state.firing_node(*firing).ok_or_else(invalid)?;
        let path = node_name(state.live().graph(), node)?;
        if !outcome.status.failed() { continue; }
        let code = match outcome.class.as_deref().filter(|text| !text.trim().is_empty() && results::safe(&json!(text))) {
            Some(code) => code,
            None => "step_failed",
        };
        let message = match outcome.message.as_deref().filter(|text| !text.trim().is_empty() && results::safe(&json!(text))) {
            Some(message) => message,
            None => "Step failed",
        };
        let path = if results::safe(&json!(path)) { path } else { "step" };
        failures.push(json!({"code": code, "path": path, "message": message, "firing": firing.get(), "attempt": attempt}));
    }
    Ok(failures)
}

fn decode_frames(
    frames: Vec<PgRow>,
    length: usize,
) -> Result<(Vec<Record>, Vec<Value>, usize), sqlx::Error> {
    let mut log = Vec::with_capacity(length);
    let mut timeline = Vec::with_capacity(frames.len());
    let mut total = 0_usize;
    for frame in frames {
        let first: i64 = frame.try_get("first_seq")?;
        let count: i32 = frame.try_get("count")?;
        let body = frame
            .try_get::<Option<&[u8]>, _>("body")?
            .ok_or_else(invalid)?;
        total = total.checked_add(body.len()).ok_or_else(invalid)?;
        if body.is_empty() || total > limits::MAX_LOG_BYTES {
            return Err(invalid());
        }
        let records = codec::decode(body).map_err(|_| invalid())?;
        let first_usize = usize::try_from(first).map_err(|_| invalid())?;
        let count_usize = usize::try_from(count).map_err(|_| invalid())?;
        if first_usize != log.len()
            || count_usize == 0
            || count_usize != records.len()
            || log.len().checked_add(records.len()).ok_or_else(invalid)? > length
        {
            return Err(invalid());
        }
        let mut events = Vec::with_capacity(records.len());
        for stored in records {
            let record = wire::decode(&stored).map_err(|_| invalid())?;
            if let Record::Host(event) = &record {
                events.push(event_summary(event, log.len()));
            }
            log.push(record);
        }
        let at: &str = frame.try_get("at")?;
        let cost: i64 = frame.try_get("reserved_microusd")?;
        if at.len() > limits::MAX_WORKFLOW_BYTES {
            return Err(invalid());
        }
        timeline.push(json!({"first_seq": first, "count": count, "at": at, "cost_microusd": cost, "events": events}));
    }
    tools::mark_invoked(&mut timeline);
    Ok((log, timeline, total))
}

fn outcome_values(state: &State) -> Result<Vec<Value>, sqlx::Error> {
    let mut outcomes = Vec::new();
    for (node, generation, attempts, outcome) in state.completions() {
        let name = node_name(state.live().graph(), node)?;
        let mut value = json!({"node": name, "generation": generation, "attempts": attempts, "status": status_value(outcome.status)?});
        if outcome.status.failed() {
            let code = match outcome.class.as_deref() {
                Some(class) if !class.trim().is_empty() && results::safe(&json!(class)) => class,
                _ => "step_failed",
            };
            let message = match outcome.message.as_deref() {
                Some(message) if !message.trim().is_empty() && results::safe(&json!(message)) => message,
                _ => "Step failed",
            };
            set_field(&mut value, "error", json!({"code": code, "path": name, "message": message}));
            if let Some(errors) = outcome.output.get("child_errors").and_then(Value::as_array).filter(|_| outcome.class.as_deref() == Some("child_failed")) {
                let nested: Vec<Value> = errors.iter().filter_map(|error| {
                    let path = error.get("path")?.as_str()?;
                    let code = error.get("code")?.as_str()?;
                    let message = error.get("message")?.as_str()?;
                    let diagnostic = json!({"code": code, "path": format!("{name}.{path}"), "message": message});
                    results::safe(&diagnostic).then_some(diagnostic)
                }).collect();
                if !nested.is_empty() {
                    set_field(&mut value, "child_errors", Value::Array(nested));
                }
            }
        }
        if results::safe(&outcome.output) {
            set_field(&mut value, "output", (*outcome.output).clone());
        }
        if let Some(class) = &outcome.class {
            let class_value = Value::String(class.clone());
            if results::safe(&class_value) {
                set_field(&mut value, "class", class_value);
            }
        }
        if let Some(original) = &outcome.original {
            let mut summary = json!({"status": status_value(original.status)?});
            if let Some(class) = &original.class {
                let class = Value::String(class.clone());
                if results::safe(&class) {
                    set_field(&mut summary, "class", class);
                }
            }
            set_field(&mut value, "original", summary);
        }
        outcomes.push(value);
    }
    Ok(outcomes)
}

fn node_name(graph: &Graph, node: NodeId) -> Result<&str, sqlx::Error> {
    assert!(graph.nodes.len() <= limits::MAX_GRAPH_NODES);
    let index = node.as_usize();
    match graph.nodes.get(index) {
        Some(node) => Ok(node.name.as_str()),
        None => Err(invalid()),
    }
}

fn rule_value(rule: Rule) -> Result<Value, sqlx::Error> {
    let value = serde_json::to_value(rule).map_err(|_| invalid())?;
    assert!(value.is_string());
    Ok(value)
}

fn status_value(status: Status) -> Result<Value, sqlx::Error> {
    let value = serde_json::to_value(status).map_err(|_| invalid())?;
    assert!(value.is_string());
    Ok(value)
}

fn event_summary(event: &Event, seq: usize) -> Value {
    assert!(seq <= limits::MAX_LOG_RECORDS);
    assert!(seq < limits::MAX_LOG_RECORDS || seq == limits::MAX_LOG_RECORDS);
    match event {
        Event::Started { .. } | Event::StartedUnder { .. } | Event::StartedWithCounts { .. } => {
            json!({"seq":seq, "kind":"started"})
        }
        Event::Admitted {
            firing, attempt, ..
        } => {
            json!({"seq":seq, "kind":"admitted", "firing":firing.map(|id| id.get()), "attempt":attempt})
        }
        Event::StepStarted { firing, attempt } => {
            json!({"seq":seq, "kind":"step_started", "firing":firing.get(), "attempt":attempt})
        }
        Event::Progress {
            firing, attempt, value,
        } => {
            let mut summary = json!({"seq":seq, "kind":"progress", "firing":firing.get(), "attempt":attempt, "progress_kind":progress::kind(value)});
            if let Some(offered) = tools::offered(value) {
                set_field(&mut summary, "offered_tools", Value::Array(offered));
            }
            if let Some(name) = tools::invoked(value) {
                set_field(&mut summary, "invoked_tool", Value::String(name.to_owned()));
            }
            summary
        }
        Event::Finished {
            firing,
            attempt,
            outcome,
        } => {
            json!({"seq":seq, "kind":"finished", "firing":firing.get(), "attempt":attempt, "status": outcome.status})
        }
        Event::Routed {
            firing, attempt, ..
        } => json!({"seq":seq, "kind":"routed", "firing":firing.get(), "attempt":attempt}),
        Event::Elapsed { firing, attempt } => {
            json!({"seq":seq, "kind":"elapsed", "firing":firing.get(), "attempt":attempt})
        }
        Event::Cancel(_) => json!({"seq":seq, "kind":"cancel"}),
        Event::Kill(_) => json!({"seq":seq, "kind":"kill"}),
        Event::Deliver { .. } => json!({"seq":seq, "kind":"deliver"}),
        Event::Acquired(_) => json!({"seq":seq, "kind":"acquired"}),
        Event::ScopeFailed(_) => json!({"seq":seq, "kind":"scope_failed"}),
        Event::RejectedPayload => json!({"seq":seq, "kind":"rejected_payload"}),
    }
}

fn route_group(graph: &Graph, group: Proposal) -> Result<Value, sqlx::Error> {
    assert!(group.candidates.len() <= limits::MAX_GRAPH_EDGES);
    let mut value =
        json!({"group": group.group, "tier": group.tier, "rule": rule_value(group.rule)?});
    let candidate_count = group.candidates.len();
    let mut candidates = Vec::with_capacity(candidate_count);
    for candidate in group.candidates {
        let name = node_name(graph, candidate.target)?;
        candidates.push(json!({"edge": candidate.edge.get(), "target": name, "rank": candidate.rank, "weight": candidate.weight, "restart": candidate.restart}));
    }
    assert!(candidates.len() <= limits::MAX_GRAPH_EDGES);
    assert!(candidates.len() == candidate_count);
    set_field(&mut value, "candidates", Value::Array(candidates));
    Ok(value)
}

fn activity(
    state: &State,
    log: &[Record],
    commands: Vec<Command>,
) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
    let graph = state.live().graph();
    assert!(graph.nodes.len() <= limits::MAX_GRAPH_NODES);
    assert!(graph.edges.len() <= limits::MAX_GRAPH_EDGES);
    let (active, busy) = active_values(state, graph, commands)?;
    let never_ran = never_ran_values(state, graph, log, &busy)?;
    Ok((active, never_ran))
}

fn active_values(
    state: &State,
    graph: &Graph,
    commands: Vec<Command>,
) -> Result<(Vec<Value>, Vec<bool>), sqlx::Error> {
    let node_count = graph.nodes.len();
    let mut active = Vec::new();
    let mut busy = vec![false; node_count];
    for command in commands.into_iter().chain(state.pending_starts()) {
        let (id, phase) = match command {
            Command::Admit {
                firing: None,
                attempt,
            } => {
                active.push(json!({"phase": "admission", "node": Value::Null, "firing": Value::Null, "attempt": attempt}));
                continue;
            }
            Command::Admit {
                firing: Some(id), ..
            } => (id, "admission"),
            Command::Resolve { firing, .. } => (firing, "routing"),
            Command::Start { firing, .. } => (firing, "step"),
            Command::Retry { firing, .. } => (firing, "retry"),
            _ => continue,
        };
        let Some((node, attempt)) = state.attempt(id) else {
            continue;
        };
        assert!(node.as_usize() < node_count);
        let name = node_name(graph, node)?;
        let mut value =
            json!({"node": name, "firing": id.get(), "attempt": attempt, "phase": phase});
        if let Command::Resolve {
            groups,
            restart_allowed,
            ..
        } = command
        {
            assert!(groups.len() <= limits::MAX_GRAPH_EDGES);
            let group_count = groups.len();
            let mut group_values = Vec::with_capacity(group_count);
            for group in groups {
                group_values.push(route_group(graph, group)?);
            }
            assert!(group_values.len() <= limits::MAX_GRAPH_EDGES);
            assert!(group_values.len() == group_count);
            set_field(&mut value, "restart_allowed", json!(restart_allowed));
            set_field(&mut value, "groups", Value::Array(group_values));
        }
        match busy.get_mut(node.as_usize()) {
            Some(slot) => {
                *slot = true;
            }
            None => return Err(invalid()),
        }
        active.push(value);
    }
    Ok((active, busy))
}

fn never_ran_values(
    state: &State,
    graph: &Graph,
    log: &[Record],
    busy: &[bool],
) -> Result<Vec<Value>, sqlx::Error> {
    let live = state.live();
    let node_count = graph.nodes.len();
    let edge_count = graph.edges.len();
    let mut arrivals = vec![None; edge_count];
    let mut latest = vec![0; node_count];
    for record in log {
        if let Record::Emitted { to, token } = record {
            let edge_index = token.edge.as_usize();
            if token.from.get() == 0 {
                continue;
            }
            assert!(to.as_usize() < node_count);
            if let Some(slot) = arrivals.get_mut(edge_index) {
                *slot = Some(token.generation);
            }
            if let Some(slot) = latest.get_mut(to.as_usize()) {
                *slot = (*slot).max(token.generation);
            }
        }
    }
    assert!(arrivals.len() == edge_count);
    assert!(latest.len() == node_count);
    let mut missing: Vec<Vec<String>> = vec![Vec::new(); node_count];
    for edge in &graph.edges {
        let to = edge.to.as_usize();
        assert!(to < node_count);
        assert!(edge.id.as_usize() < edge_count);
        let arrival = match arrivals.get(edge.id.as_usize()).copied() {
            Some(slot) => slot,
            None => None,
        };
        let latest_gen = match latest.get(to).copied() {
            Some(latest_gen) => latest_gen,
            None => 0,
        };
        if !edge.restart && !edge.back && live.edge_active(edge.id) && arrival != Some(latest_gen) {
            let from_name = node_name(graph, edge.from)?;
            if let Some(slot) = missing.get_mut(to) {
                slot.push(from_name.to_owned());
            }
        }
    }
    assert!(missing.len() == node_count);
    assert!(missing.len() <= limits::MAX_GRAPH_NODES);
    let mut never_ran = Vec::new();
    for index in 0..node_count {
        assert!(index < node_count);
        let id = NodeId::new(u32::try_from(index).map_err(|_| invalid())?);
        let busy_flag = match busy.get(index).copied() {
            Some(busy_flag) => busy_flag,
            None => false,
        };
        if live.active(id) && !busy_flag && state.result(id).is_none() {
            let name = graph.nodes.get(index).ok_or_else(invalid)?.name.clone();
            assert!(name.len() <= limits::MAX_WORKFLOW_BYTES);
            let waiting = missing.get(index).ok_or_else(invalid)?.clone();
            assert!(waiting.len() <= limits::MAX_GRAPH_EDGES);
            assert!(waiting.len() <= edge_count);
            never_ran.push(json!({"node": name, "waiting_on": Value::Array(waiting.into_iter().map(Value::String).collect())}));
        }
    }
    Ok(never_ran)
}
