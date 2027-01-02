use scarlett_flow::limits;
use serde_json::{Value, json};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::{inspect_single, invalid, results, set_field};
use crate::flow::{steps::Job, store::codec};

pub(super) async fn attach(
    pool: &PgPool,
    project: &str,
    run: Uuid,
    report: &mut Value,
) -> Result<(), sqlx::Error> {
    let Some(execution) = report.get("execution").and_then(Value::as_i64) else {
        return Ok(());
    };
    if report.get("step_failures").and_then(Value::as_array).is_none() {
        return Ok(());
    }
    let execution = i32::try_from(execution).map_err(|_| invalid())?;
    let mut pending = vec![(run, execution, String::new(), 0usize)];
    let mut failures = Vec::new();
    let mut failure_bytes = 0usize;
    let mut visited = 0usize;
    while let Some((parent, execution, prefix, depth)) = pending.pop() {
        let mut cursor = Uuid::nil();
        loop {
            let rows = sqlx::query(
                "SELECT c.run_id, c.execution, s.body FROM flow.run c
                 JOIN flow.run p ON p.run_id=c.parent_run AND p.project_id=c.project_id
                 JOIN flow.step s ON s.run_id=p.run_id AND s.execution=$3
                   AND c.start_key=concat('child:',s.run_id,':',s.execution,':',s.firing,':',s.attempt)
                 WHERE p.project_id=$1 AND p.run_id=$2 AND c.run_id>$4
                 ORDER BY c.run_id LIMIT 64",
            )
            .bind(project).bind(parent).bind(execution).bind(cursor)
            .fetch_all(pool).await?;
            let more = rows.len() == 64;
            for row in rows {
                visited = visited.checked_add(1).ok_or_else(invalid)?;
                if visited > limits::MAX_LOG_RECORDS || depth >= limits::MAX_NESTED_RUN_DEPTH {
                    return Err(invalid());
                }
                let child: Uuid = row.try_get("run_id")?;
                cursor = child;
                let body: &[u8] = row.try_get("body")?;
                let job: Job = serde_json::from_str(&codec::unpack(body)?).map_err(|_| invalid())?;
                let name = if results::safe(&json!(job.node)) { job.node } else { String::from("step") };
                let path = if prefix.is_empty() { name } else { format!("{prefix}.{name}") };
                let child_execution: i32 = row.try_get("execution")?;
                if child_execution < 0 || usize::try_from(child_execution).map_err(|_| invalid())? >= limits::MAX_EXECUTIONS {
                    return Err(invalid());
                }
                for child_execution in 0..=child_execution {
                    let detail = inspect_single(pool, project, child, Some(child_execution)).await?;
                    let entries = detail.get("step_failures").and_then(Value::as_array).ok_or_else(invalid)?;
                    for entry in entries {
                        let child_path = entry.get("path").and_then(Value::as_str).ok_or_else(invalid)?;
                        let mut entry = entry.clone();
                        entry["path"] = json!(format!("{path}.{child_path}"));
                        if !results::safe(&entry) { return Err(invalid()); }
                        let size = serde_json::to_vec(&entry).map_err(|_| invalid())?.len();
                        failure_bytes = failure_bytes.checked_add(size).ok_or_else(invalid)?;
                        if failure_bytes > limits::MAX_LOG_BYTES { return Err(invalid()); }
                        failures.push(entry);
                    }
                    pending.push((child, child_execution, path.clone(), depth + 1));
                }
            }
            if !more { break; }
        }
    }
    let target = report.get_mut("step_failures").and_then(Value::as_array_mut).ok_or_else(invalid)?;
    target.extend(failures);
    let nested = target.clone();
    if let Some(outcomes) = report.get_mut("outcomes").and_then(Value::as_array_mut) {
        for outcome in outcomes {
            let Some(name) = outcome.get("node").and_then(Value::as_str) else { continue };
            let prefix = format!("{name}.");
            let errors: Vec<Value> = nested.iter().filter(|entry| entry.get("path").and_then(Value::as_str).is_some_and(|path| path.starts_with(&prefix)))
                .map(|entry| json!({"code":entry["code"],"path":entry["path"],"message":entry["message"]})).collect();
            if !errors.is_empty() && outcome.get("error").is_some() {
                set_field(outcome, "child_errors", Value::Array(errors));
            }
        }
    }
    Ok(())
}
