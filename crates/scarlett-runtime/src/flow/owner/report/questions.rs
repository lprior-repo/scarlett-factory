use std::collections::BTreeMap;

use scarlett_flow::{Command, graph::Graph, limits};
use serde_json::{Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{ENGINE_VERSION, invalid, results};

const MAX_QUESTION_BYTES: usize = 4096;

pub(super) type Pending = BTreeMap<(i64, i32), Option<String>>;

pub(super) async fn pending(
    tx: &mut Transaction<'_, Postgres>,
    project: &str,
    run: Uuid,
    execution: i32,
) -> Result<Pending, sqlx::Error> {
    let rows = sqlx::query_as::<_, (i64, i32, Option<String>)>(
        "SELECT s.firing, s.attempt, (SELECT min(t.due_at)::text FROM flow.timer t
             WHERE t.run_id = s.run_id AND t.execution = s.execution
               AND t.firing = s.firing AND t.attempt = s.attempt AND t.kind = 'timeout')
         FROM flow.step s
         JOIN flow.run r USING (run_id, execution, shard)
         JOIN flow.shard h USING (shard, engine_version)
         WHERE r.project_id = $1 AND s.run_id = $2 AND s.execution = $3
           AND r.engine_version = $4 AND r.status IN ('running','waiting-budget')
           AND s.state = 'queued' AND s.queue = 'wait' AND s.signal IS NULL
           AND s.claimed_by IS NULL AND s.claim_until IS NULL AND s.local_lease IS NULL
           AND NOT EXISTS (
               SELECT 1 FROM flow.timer t
               WHERE t.run_id = s.run_id AND t.execution = s.execution
                 AND t.firing = s.firing AND t.attempt = s.attempt
                 AND t.kind IN ('timeout', 'cancel_grace') AND t.due_at <= clock_timestamp()
           )
           AND NOT EXISTS (
               SELECT 1 FROM flow.inbox m WHERE m.run_id = s.run_id AND (
                   m.dedupe_key = concat('control:', s.execution, ':', s.firing, ':', s.attempt)
                   OR (m.applied_at IS NULL AND m.dedupe_key = concat('external:cancel:', s.execution))
               )
           )
         ORDER BY s.firing, s.attempt LIMIT $5",
    )
    .bind(project)
    .bind(run)
    .bind(execution)
    .bind(ENGINE_VERSION)
    .bind(i64::try_from(limits::MAX_RUNNING_STEPS).map_err(|_| invalid())?)
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(|(firing, attempt, deadline)| ((firing, attempt), deadline)).collect())
}

pub(super) fn project(graph: &Graph, commands: &[Command], pending: &Pending) -> Vec<Value> {
    commands
        .iter()
        .filter_map(|command| question(graph, command, pending))
        .take(pending.len())
        .collect()
}

fn question(graph: &Graph, command: &Command, pending: &Pending) -> Option<Value> {
    let Command::Start {
        firing,
        node,
        attempt,
        config,
        ..
    } = command
    else {
        return None;
    };
    let Ok(attempt) = i32::try_from(*attempt) else {
        return None;
    };
    let key = (i64::from(firing.get()), attempt);
    let deadline = pending.get(&key)?;
    let node = graph.nodes.get(node.as_usize())?;
    let text = config.get("question")?.as_str()?;
    if node.kind != "ask"
        || node.name.len() > MAX_QUESTION_BYTES
        || node.name.chars().any(char::is_control)
        || text.len() > MAX_QUESTION_BYTES
        || text.trim().is_empty()
        || text.chars().any(char::is_control)
    {
        return None;
    }
    let value = json!({
        "node": node.name, "question": text, "firing": firing.get(), "attempt": attempt,
        "deadline": deadline, "question_type": config.get("question_type"),
        "options": config.get("options"), "allow_freeform": config.get("allow_freeform"),
        "default": config.get("default"), "context": config.get("prompt")
    });
    results::safe(&value).then_some(value)
}
