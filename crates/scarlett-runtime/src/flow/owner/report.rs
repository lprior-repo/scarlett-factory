use scarlett_flow::engine::Proposal;
use scarlett_flow::graph::{Graph, NodeId};
use scarlett_flow::{Command, Event, Record, State, check, limits, owed, replay};
use serde_json::{Value, json};
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;

use super::{ENGINE_VERSION, wire};
use crate::flow::{steps::results, store::codec};

fn invalid() -> sqlx::Error {
    sqlx::Error::Protocol("invalid workflow history".into())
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
    let mut tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query(
        "SELECT r.engine_version, r.execution, r.next_seq, r.log_bytes, r.status, r.result,
                encode(r.graph_digest, 'hex') AS digest,
                CASE WHEN sha256(g.body) = r.graph_digest THEN g.body END AS graph
         FROM flow.run r JOIN flow.graph g ON g.digest = r.graph_digest
         WHERE r.project_id = $1 AND r.run_id = $2 AND r.shard >= 64",
    )
    .bind(project)
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    let current: i32 = row.try_get("execution")?;
    let execution = requested.unwrap_or(current);
    if !(0..=current).contains(&execution) {
        return Err(sqlx::Error::RowNotFound);
    }
    let version: i32 = row.try_get("engine_version")?;
    let status: &str = row.try_get("status")?;
    let summaries = sqlx::query_as::<_, (i32, i64, i64, i64)>(
        "SELECT t.execution, sum(t.count)::bigint, sum(octet_length(t.body))::bigint,
                sum(t.reserved_microusd)::bigint
         FROM flow.record t JOIN flow.run r USING (run_id)
         WHERE r.project_id=$1 AND r.run_id=$2 AND t.execution BETWEEN 0 AND r.execution
         GROUP BY t.execution ORDER BY t.execution LIMIT 32",
    )
    .bind(project)
    .bind(run)
    .fetch_all(&mut *tx)
    .await?;
    let mut total = 0_i64;
    let mut selected = None;
    let mut executions = Vec::with_capacity(summaries.len());
    for (id, count, size, cost) in summaries {
        total = total.checked_add(cost).ok_or_else(invalid)?;
        if id == execution {
            selected = Some((count, size, cost));
        }
        executions.push(json!({"execution":id,"records":count,"cost_microusd":cost}));
    }
    let (length, bytes, cost) = if execution == current {
        (
            row.try_get("next_seq")?,
            row.try_get("log_bytes")?,
            selected.map_or(0, |(_, _, cost)| cost),
        )
    } else {
        selected.ok_or_else(invalid)?
    };
    let mut report = json!({
        "run_id": run.to_string(), "project": project, "engine_version": version,
        "execution": execution, "current_execution": current, "status": status, "digest": row.try_get::<&str, _>("digest")?,
        "cost_microusd": total, "execution_cost_microusd":cost, "executions":executions, "next_seq": length
    });
    if version != ENGINE_VERSION {
        tx.commit().await?;
        report["history_error"] = json!("unsupported_version");
        return Ok(report);
    }
    let frames = sqlx::query(
        "SELECT t.first_seq, t.count, t.recorded_at::text AS at, t.reserved_microusd,
                CASE WHEN sum(octet_length(t.body)) OVER (ORDER BY t.first_seq) <= $4
                     THEN t.body END AS body
         FROM flow.record t JOIN flow.run r USING (run_id)
         WHERE r.project_id = $1 AND r.run_id = $2 AND t.execution=$3 ORDER BY t.first_seq LIMIT 100001",
    )
    .bind(project)
    .bind(run)
    .bind(execution)
    .bind(bytes.min(limits::MAX_LOG_BYTES as i64))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    if execution == current
        && let Some(bytes) = row.try_get::<Option<&[u8]>, _>("result")?
    {
        if let Ok(text) = codec::unpack(bytes)
            && let Ok(value) = serde_json::from_str::<Value>(&text)
            && results::safe(&value)
        {
            report["result"] = value;
        } else {
            report["result_error"] = json!("invalid_result");
        }
    }
    match projection(&row, frames, length, bytes) {
        Ok(Value::Object(fields)) => report.as_object_mut().ok_or_else(invalid)?.extend(fields),
        Err(sqlx::Error::Protocol(_)) => report["history_error"] = json!("invalid_history"),
        Err(error) => return Err(error),
        _ => return Err(invalid()),
    }
    Ok(report)
}

fn projection(
    row: &PgRow,
    frames: Vec<PgRow>,
    length: i64,
    expected_bytes: i64,
) -> Result<Value, sqlx::Error> {
    let bytes = row
        .try_get::<Option<&[u8]>, _>("graph")?
        .ok_or_else(invalid)?;
    let graph =
        check(serde_json::from_slice(bytes).map_err(|_| invalid())?).map_err(|_| invalid())?;
    let length = usize::try_from(length).map_err(|_| invalid())?;
    if length > limits::MAX_LOG_RECORDS {
        return Err(invalid());
    }
    let mut log = Vec::with_capacity(length);
    let mut timeline = Vec::with_capacity(frames.len());
    let mut total = 0;
    for frame in frames {
        let first: i64 = frame.try_get("first_seq")?;
        let count: i32 = frame.try_get("count")?;
        let body = frame
            .try_get::<Option<&[u8]>, _>("body")?
            .ok_or_else(invalid)?;
        total += body.len();
        let records = codec::decode(body).map_err(|_| invalid())?;
        if first != log.len() as i64
            || records.len() != count as usize
            || log.len() + records.len() > length
        {
            return Err(invalid());
        }
        let mut events = Vec::new();
        for stored in records {
            let record = wire::decode(&stored).map_err(|_| invalid())?;
            if let Record::Host(event) = &record {
                events.push(event_summary(event, log.len()));
            }
            log.push(record);
        }
        timeline.push(
            json!({"first_seq": first, "count": count, "at": frame.try_get::<&str, _>("at")?,
            "cost_microusd": frame.try_get::<i64, _>("reserved_microusd")?, "events": events}),
        );
    }
    if log.len() != length || total as i64 != expected_bytes {
        return Err(invalid());
    }
    let state = replay(graph, &log).map_err(|_| invalid())?;
    if state.unverified().next().is_some() {
        return Err(invalid());
    }
    let (active, never_ran) = activity(&state, &log);
    let mut outcomes = Vec::new();
    for (node, generation, attempts, outcome) in state.completions() {
        let mut value = json!({"node": state.live().graph().nodes[node.as_usize()].name,
            "generation": generation, "attempts": attempts, "status": outcome.status});
        if results::safe(&outcome.output) {
            value["output"] = outcome.output.as_ref().to_owned();
        }
        if let Some(class) = &outcome.class {
            let class = Value::String(class.to_owned());
            if results::safe(&class) {
                value["class"] = class;
            }
        }
        outcomes.push(value);
    }
    let mut report = json!({"errors": state.errors()});
    report["active"] = Value::Array(active);
    report["never_ran"] = Value::Array(never_ran);
    report["timeline"] = Value::Array(timeline);
    report["outcomes"] = Value::Array(outcomes);
    Ok(report)
}

fn event_summary(event: &Event, seq: usize) -> Value {
    let (label, step) = match event {
        Event::Started { .. } | Event::StartedWithCounts { .. } => ("started", None),
        Event::Admitted {
            firing, attempt, ..
        } => ("admitted", firing.map(|id| (id, *attempt))),
        Event::StepStarted { firing, attempt } => ("step_started", Some((*firing, *attempt))),
        Event::Progress {
            firing, attempt, ..
        } => ("progress", Some((*firing, *attempt))),
        Event::Finished {
            firing,
            attempt,
            outcome,
        } => {
            return json!({"seq":seq, "kind":"finished",
            "firing":firing.get(), "attempt":attempt, "status": outcome.status});
        }
        Event::Routed {
            firing, attempt, ..
        } => ("routed", Some((*firing, *attempt))),
        Event::Elapsed { firing, attempt } => ("elapsed", Some((*firing, *attempt))),
        Event::Cancel(_) => ("cancel", None),
        Event::Kill(_) => ("kill", None),
        Event::Deliver { .. } => ("deliver", None),
        Event::Acquired(_) => ("acquired", None),
        Event::ScopeFailed(_) => ("scope_failed", None),
        Event::RejectedPayload => ("rejected_payload", None),
    };
    match step {
        Some((id, attempt)) => {
            json!({"seq":seq, "kind":label, "firing":id.get(), "attempt":attempt})
        }
        None => json!({"seq":seq, "kind":label}),
    }
}

fn route_group(graph: &Graph, group: Proposal) -> Value {
    let mut value = json!({"group": group.group, "tier": group.tier, "rule": group.rule});
    value["candidates"] = group
        .candidates
        .into_iter()
        .map(|candidate| {
            json!({
                "edge": candidate.edge.get(),
                "target": graph.nodes[candidate.target.as_usize()].name,
                "rank": candidate.rank,
                "weight": candidate.weight,
                "restart": candidate.restart,
            })
        })
        .collect();
    value
}

fn activity(state: &State, log: &[Record]) -> (Vec<Value>, Vec<Value>) {
    let live = state.live();
    let graph = live.graph();
    let mut active = Vec::new();
    let mut busy = vec![false; graph.nodes.len()];
    for command in owed(state).into_iter().chain(state.pending_starts()) {
        let (id, phase) = match command {
            Command::Admit {
                firing: None,
                attempt,
            } => {
                active.push(json!({
                    "phase": "admission", "node": null, "firing": null, "attempt": attempt
                }));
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
        if let Some((node, attempt)) = state.attempt(id) {
            busy[node.as_usize()] = true;
            let mut value = json!({"node": graph.nodes[node.as_usize()].name, "firing":id.get(),
                "attempt":attempt, "phase":phase});
            if let Command::Resolve {
                groups,
                restart_allowed,
                ..
            } = command
            {
                value["restart_allowed"] = json!(restart_allowed);
                value["groups"] = groups
                    .into_iter()
                    .map(|group| route_group(graph, group))
                    .collect();
            }
            active.push(value);
        }
    }
    let mut arrivals = vec![None; graph.edges.len()];
    let mut latest = vec![0; graph.nodes.len()];
    for record in log {
        if let Record::Emitted { to, token } = record
            && let Some(generation) = arrivals.get_mut(token.edge.as_usize())
        {
            *generation = Some(token.generation);
            latest[to.as_usize()] = latest[to.as_usize()].max(token.generation);
        }
    }
    let mut missing = vec![Vec::new(); graph.nodes.len()];
    for edge in &graph.edges {
        let to = edge.to.as_usize();
        if !edge.restart
            && !edge.back
            && live.edge_active(edge.id)
            && arrivals[edge.id.as_usize()] != Some(latest[to])
        {
            missing[to].push(&graph.nodes[edge.from.as_usize()].name);
        }
    }
    let mut never_ran = Vec::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        let id = NodeId::new(index as u32);
        if live.active(id) && !busy[index] && state.result(id).is_none() {
            never_ran.push(json!({"node":node.name, "waiting_on":missing[index]}));
        }
    }
    (active, never_ran)
}
