use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader};

const MAX_LINE: usize = 4 * 1024 * 1024;
const MAX_RECORDS: usize = 2_000_000;
const MAX_PATHS: usize = 256;

#[derive(Default)]
struct Coverage {
    cases: usize,
    shapes: BTreeSet<[u8; 32]>,
    schedules: BTreeSet<[u8; 32]>,
    failed_attempts: usize,
    retries: usize,
    parallel_overlap: usize,
    cancels: usize,
    kills: usize,
    execution_blocks: usize,
    attempt_blocks: usize,
    executions: BTreeSet<u64>,
    attempts: BTreeSet<u64>,
    ids: BTreeSet<String>,
    fingerprints: BTreeSet<[u8; 32]>,
}

fn capped_line<R: BufRead>(reader: &mut R, line: &mut Vec<u8>) -> io::Result<Option<()>> {
    line.clear();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok((!line.is_empty()).then_some(()));
        }
        let take = buf
            .iter()
            .position(|b| *b == b'\n')
            .map_or(buf.len(), |n| n + 1);
        if line.len().checked_add(take).is_none_or(|n| n > MAX_LINE) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line_too_large"));
        }
        let terminated = buf[..take].contains(&b'\n');
        line.extend_from_slice(&buf[..take]);
        reader.consume(take);
        if terminated {
            return Ok(Some(()));
        }
    }
}

fn canonical(value: &Value, out: &mut String, context: u8) -> Result<(), ()> {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(v) => out.push_str(if *v { "true" } else { "false" }),
        Value::Number(v) => out.push_str(&v.to_string()),
        Value::String(v) => out.push_str(&serde_json::to_string(v).map_err(|_| ())?),
        Value::Array(values) => {
            out.push('[');
            for (i, value) in values.iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                canonical(value, out, if context == 2 { 3 } else { context })?;
            }
            out.push(']');
        }
        Value::Object(values) => {
            let mut entries: Vec<_> = values
                .iter()
                .filter(|(key, _)| !(context == 3 && *key == "name"))
                .collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (i, (key, value)) in entries.into_iter().enumerate() {
                if i != 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).map_err(|_| ())?);
                out.push(':');
                let child = if context == 1 && *key == "nodes" {
                    2
                } else {
                    0
                };
                canonical(value, out, child)?;
            }
            out.push('}');
        }
    }
    Ok(())
}
fn digest(value: &Value, graph: bool) -> Result<[u8; 32], ()> {
    let mut text = String::new();
    canonical(value, &mut text, if graph { 1 } else { 0 })?;
    Ok(Sha256::digest(text.as_bytes()).into())
}

fn workload_digest(graph: &Value, host_inputs: &Value) -> Result<[u8; 32], ()> {
    let mut text = String::new();
    canonical(graph, &mut text, 1)?;
    text.push('\0');
    canonical(host_inputs, &mut text, 0)?;
    Ok(Sha256::digest(text.as_bytes()).into())
}

fn object<'a>(value: &'a Value) -> Result<&'a Map<String, Value>, &'static str> {
    value.as_object().ok_or("wrong_shape")
}

fn status(value: &Value) -> Option<&str> {
    match value {
        Value::String(s) => Some(s.as_str()),
        Value::Object(o) if o.len() == 1 => o.keys().next().map(String::as_str),
        _ => None,
    }
}

fn event_key(event: &Value) -> Option<String> {
    let obj = event.as_object()?;
    let kind = obj.get("event")?.as_str().filter(|kind| !kind.is_empty())?;
    match kind {
        "execution.started" => Some(format!("{kind}:{}", obj.get("execution_index")?.as_u64()?)),
        "step.started" | "step.finished" => Some(format!(
            "{kind}:{}:{}",
            obj.get("firing")?.as_u64()?,
            obj.get("attempt")?.as_u64()?
        )),
        "admission.decided" => {
            let id = obj.get("decision_id")?;
            if let Some(attempt) = id.as_object()?.get("attempt_start") {
                Some(format!(
                    "{kind}:{}:{}",
                    attempt.get("firing")?.as_u64()?,
                    attempt.get("attempt")?.as_u64()?
                ))
            } else if id.as_str() == Some("execution_start") {
                Some(format!("{kind}:execution"))
            } else {
                None
            }
        }
        "routing.resolved" => {
            let route = obj.get("decision_id")?.as_object()?.get("route")?;
            Some(format!(
                "{kind}:{}:{}",
                route.get("firing")?.as_u64()?,
                route.get("attempt")?.as_u64()?
            ))
        }
        _ => Some(kind.to_owned()),
    }
}

fn retry_failed(
    pending: &mut BTreeSet<(u64, u64, u64)>,
    execution: u64,
    firing: u64,
    attempt: u64,
) {
    pending.insert((execution, firing, attempt));
}

fn retry_elapsed(
    pending: &mut BTreeSet<(u64, u64, u64)>,
    elapsed: &mut BTreeSet<(u64, u64, u64)>,
    execution: u64,
    firing: u64,
    next_attempt: u64,
) {
    if next_attempt > 0 && pending.remove(&(execution, firing, next_attempt - 1)) {
        elapsed.insert((execution, firing, next_attempt));
    }
}

fn retry_started(
    elapsed: &mut BTreeSet<(u64, u64, u64)>,
    execution: u64,
    firing: u64,
    attempt: u64,
) -> bool {
    attempt > 1 && elapsed.remove(&(execution, firing, attempt))
}

fn inspect(value: Value, coverage: &mut Coverage) -> Result<(), &'static str> {
    let record = object(&value)?;
    let id = record
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or("record_id")?;
    if !coverage.ids.insert(id.to_owned()) {
        return Err("duplicate_id");
    }
    let input = record.get("input").ok_or("missing_input")?;
    let expected = object(record.get("expected").ok_or("missing_expected")?)?;
    let graph = input
        .as_object()
        .and_then(|o| o.get("graph"))
        .ok_or("missing_graph")?;
    let graph_obj = object(graph)?;
    let nodes = graph_obj
        .get("nodes")
        .and_then(Value::as_array)
        .filter(|n| !n.is_empty())
        .ok_or("missing_graph_nodes")?;
    if nodes.iter().any(|node| object(node).is_err()) {
        return Err("graph_node_shape");
    }
    let inputs = input
        .as_object()
        .and_then(|o| o.get("host_inputs"))
        .and_then(Value::as_array)
        .ok_or("missing_inputs")?;
    let responses = expected
        .get("responses")
        .and_then(Value::as_array)
        .ok_or("missing_outputs")?;
    if inputs.is_empty() || responses.is_empty() || inputs.len() != responses.len() {
        return Err("input_output_count");
    }
    if inputs.iter().any(|event| event_key(event).is_none()) {
        return Err("empty_event_sequence");
    }
    for response in responses {
        let response = object(response).map_err(|_| "response_shape")?;
        let records = response
            .get("records")
            .and_then(Value::as_array)
            .ok_or("records_shape")?;
        if records.is_empty() {
            return Err("records_empty");
        }
        if response.get("commands").and_then(Value::as_array).is_none() {
            return Err("commands_shape");
        }
        object(response.get("state").ok_or("state_shape")?).map_err(|_| "state_shape")?;
    }
    let terminal = expected.get("terminal_status").ok_or("missing_terminal")?;
    let terminal_name = status(terminal).ok_or("terminal_outcome")?;
    let final_response = responses
        .last()
        .and_then(Value::as_object)
        .ok_or("response_shape")?;
    let final_state = final_response
        .get("state")
        .and_then(Value::as_object)
        .ok_or("state_shape")?;
    if final_state.get("finished").and_then(Value::as_bool) != Some(true) {
        return Err("not_terminal");
    }
    let final_status = final_state
        .get("status")
        .and_then(status)
        .ok_or("terminal_outcome")?;
    if final_status != terminal_name {
        return Err("terminal_mismatch");
    }
    let commands = final_response
        .get("commands")
        .and_then(Value::as_array)
        .ok_or("commands_shape")?;
    let terminal_commands = commands
        .iter()
        .filter_map(|command| {
            command
                .as_object()
                .and_then(|command| command.get("FinishExecution"))
                .and_then(Value::as_object)
                .and_then(|finish| finish.get("exit"))
                .and_then(Value::as_object)
                .and_then(|exit| exit.get("terminal"))
                .and_then(Value::as_object)
                .and_then(|terminal| terminal.get("status"))
                .and_then(Value::as_str)
        })
        .collect::<Vec<_>>();
    if terminal_commands.len() != 1 || terminal_commands[0] != terminal_name {
        return Err("terminal_command_mismatch");
    }
    let input_obj = object(input)?;
    let workload = workload_digest(graph, input_obj.get("host_inputs").ok_or("missing_inputs")?)
        .map_err(|_| "fingerprint")?;
    if !coverage.fingerprints.insert(workload) {
        return Err("duplicate_workload");
    }
    coverage
        .shapes
        .insert(digest(graph, true).map_err(|_| "fingerprint")?);
    let mut schedule = String::new();
    let mut running = BTreeSet::new();
    let mut started = BTreeSet::new();
    let mut finished = BTreeSet::new();
    let mut attempts: BTreeMap<(u64, u64), u64> = BTreeMap::new();
    let mut pending_failures: BTreeSet<(u64, u64, u64)> = BTreeSet::new();
    let mut elapsed_retries: BTreeSet<(u64, u64, u64)> = BTreeSet::new();
    let mut execution = 0u64;
    for event in inputs {
        let obj = event.as_object().ok_or("event_shape")?;
        let key = event_key(event).ok_or("event_shape")?;
        schedule.push_str(&key);
        schedule.push('|');
        if let Some(outcome) = obj
            .get("outcome")
            .and_then(|o| o.as_object())
            .and_then(|o| o.get("status"))
            .and_then(status)
        {
            schedule.push_str(outcome);
        }
        schedule.push(';');
        match obj.get("event").and_then(Value::as_str) {
            Some("execution.started") => {
                execution = obj
                    .get("execution_index")
                    .and_then(Value::as_u64)
                    .ok_or("event_shape")?;
            }
            Some("admission.decided") => {
                let decision_id = obj.get("decision_id");
                let block_reason = obj
                    .get("decision")
                    .and_then(Value::as_object)
                    .and_then(|d| d.get("block"))
                    .and_then(Value::as_object)
                    .and_then(|b| b.get("reason"))
                    .and_then(Value::as_str)
                    .filter(|r| !r.is_empty());
                if block_reason.is_some() {
                    let Some(decision_id) = decision_id else {
                        return Err("blocked_decision_id");
                    };
                    match decision_id {
                        Value::String(id) if id == "execution_start" => {
                            coverage.execution_blocks += 1
                        }
                        Value::Object(id) => {
                            let Some(attempt_start) =
                                id.get("attempt_start").and_then(Value::as_object)
                            else {
                                return Err("blocked_decision_id");
                            };
                            if attempt_start
                                .get("firing")
                                .and_then(Value::as_u64)
                                .is_none()
                                || attempt_start
                                    .get("attempt")
                                    .and_then(Value::as_u64)
                                    .is_none()
                            {
                                return Err("blocked_decision_id");
                            }
                            coverage.attempt_blocks += 1;
                        }
                        _ => return Err("blocked_decision_id"),
                    }
                }
            }
            Some("cancel.requested" | "control.cancel") => coverage.cancels += 1,
            Some("kill.requested" | "control.kill") => coverage.kills += 1,
            Some("retry.elapsed") => {
                let firing = obj
                    .get("firing")
                    .and_then(Value::as_u64)
                    .ok_or("event_shape")?;
                let next_attempt = obj
                    .get("next_attempt")
                    .and_then(Value::as_u64)
                    .ok_or("event_shape")?;
                retry_elapsed(
                    &mut pending_failures,
                    &mut elapsed_retries,
                    execution,
                    firing,
                    next_attempt,
                );
            }
            Some("step.finished") => {
                let firing = obj
                    .get("firing")
                    .and_then(Value::as_u64)
                    .ok_or("event_shape")?;
                let attempt = obj
                    .get("attempt")
                    .and_then(Value::as_u64)
                    .ok_or("event_shape")?;
                if !started.contains(&(execution, firing, attempt))
                    || !finished.insert((execution, firing, attempt))
                {
                    return Err("duplicate_final_event");
                }
                running.remove(&(execution, firing));
                let outcome = obj
                    .get("outcome")
                    .and_then(|o| o.as_object())
                    .and_then(|o| o.get("status"))
                    .and_then(status)
                    .unwrap_or("");
                if matches!(outcome, "failure" | "failed" | "timed_out") {
                    coverage.failed_attempts += 1;
                    let firing = obj
                        .get("firing")
                        .and_then(Value::as_u64)
                        .ok_or("event_shape")?;
                    let attempt = obj
                        .get("attempt")
                        .and_then(Value::as_u64)
                        .ok_or("event_shape")?;
                    retry_failed(&mut pending_failures, execution, firing, attempt);
                }
            }
            Some("step.started") => {
                let f = obj
                    .get("firing")
                    .and_then(Value::as_u64)
                    .ok_or("event_shape")?;
                let a = obj
                    .get("attempt")
                    .and_then(Value::as_u64)
                    .ok_or("event_shape")?;
                let next = attempts
                    .get(&(execution, f))
                    .copied()
                    .unwrap_or(0)
                    .checked_add(1)
                    .ok_or("count_overflow")?;
                if a != next || !started.insert((execution, f, a)) {
                    return Err("attempt_sequence");
                }
                attempts.insert((execution, f), a);
                running.insert((execution, f));
                if retry_started(&mut elapsed_retries, execution, f, a) {
                    coverage.retries += 1;
                }
                coverage.parallel_overlap = coverage
                    .parallel_overlap
                    .max(running.len().saturating_sub(1));
            }
            _ => {}
        }
        if let Some(execution) = obj.get("execution_index").and_then(Value::as_u64) {
            coverage.executions.insert(execution);
        }
        if let Some(attempt) = obj.get("attempt").and_then(Value::as_u64) {
            coverage.attempts.insert(attempt);
        }
    }
    coverage
        .schedules
        .insert(Sha256::digest(schedule.as_bytes()).into());
    coverage.cases = coverage.cases.checked_add(1).ok_or("count_overflow")?;
    Ok(())
}

fn audit(path: &str, coverage: &mut Coverage) -> Result<(), &'static str> {
    let file = File::open(path).map_err(|_| "io")?;
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut count = 0usize;
    while capped_line(&mut reader, &mut line)
        .map_err(|_| "line_too_large")?
        .is_some()
    {
        let text = std::str::from_utf8(&line).map_err(|_| "utf8")?.trim();
        if text.is_empty() {
            return Err("empty");
        }
        inspect(serde_json::from_str(text).map_err(|_| "json")?, coverage)?;
        count = count.checked_add(1).ok_or("count_overflow")?;
        if count > MAX_RECORDS {
            return Err("record_limit");
        }
    }
    if count == 0 {
        return Err("empty");
    }
    Ok(())
}

fn main() {
    let mut args = env::args().skip(1).peekable();
    let qualify = if args.peek().is_some_and(|arg| arg == "--qualify") {
        args.next();
        true
    } else {
        false
    };
    let paths: Vec<String> = args.collect();
    if paths.is_empty() || paths.len() > MAX_PATHS {
        eprintln!("usage");
        std::process::exit(2);
    }
    let mut coverage = Coverage::default();
    for path in &paths {
        if let Err(error) = audit(path, &mut coverage) {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
    let categories = [
        coverage.shapes.len(),
        coverage.schedules.len(),
        coverage.failed_attempts,
        coverage.retries,
        coverage.parallel_overlap,
        coverage.cancels,
        coverage.kills,
        coverage.executions.len(),
        coverage.attempts.len(),
    ];
    if qualify
        && (coverage.cases < 100_000
            || coverage.shapes.len() < 100
            || coverage.schedules.len() < 100
            || coverage.execution_blocks == 0
            || coverage.attempt_blocks == 0
            || categories.iter().any(|n| *n == 0))
    {
        eprintln!("qualification_failed");
        std::process::exit(1);
    }
    println!(
        "cases={} graph_shapes={} event_schedules={} failed_attempts={} retries={} parallel_overlap={} cancels={} kills={} execution_blocks={} attempt_blocks={} executions={} attempts={}",
        coverage.cases,
        coverage.shapes.len(),
        coverage.schedules.len(),
        coverage.failed_attempts,
        coverage.retries,
        coverage.parallel_overlap,
        coverage.cancels,
        coverage.kills,
        coverage.execution_blocks,
        coverage.attempt_blocks,
        coverage.executions.len(),
        coverage.attempts.len()
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn retry_counts_only_validated_failure_elapsed_and_started_attempt() {
        let mut pending = BTreeSet::new();
        let mut elapsed = BTreeSet::new();
        retry_failed(&mut pending, 0, 7, 1);
        retry_elapsed(&mut pending, &mut elapsed, 0, 7, 2);
        assert!(retry_started(&mut elapsed, 0, 7, 2));
        assert!(!retry_started(&mut elapsed, 0, 7, 2));
    }

    #[test]
    fn retry_rejects_unvalidated_or_wrong_attempt_events() {
        let mut pending = BTreeSet::new();
        let mut elapsed = BTreeSet::new();
        retry_elapsed(&mut pending, &mut elapsed, 0, 7, 2);
        assert!(!retry_started(&mut elapsed, 0, 7, 2));
        retry_failed(&mut pending, 0, 7, 1);
        retry_elapsed(&mut pending, &mut elapsed, 0, 7, 3);
        assert!(!retry_started(&mut elapsed, 0, 7, 2));
        assert!(retry_started(&mut elapsed, 0, 7, 3));
    }

    #[test]
    fn graph_name_only_does_not_change_shape() {
        let a = serde_json::json!({"nodes":[{"name":"a","id":1}],"edges":[[0,1]],"config":{"x":1}});
        let b = serde_json::json!({"nodes":[{"name":"b","id":1}],"edges":[[0,1]],"config":{"x":1}});
        assert_eq!(digest(&a, true).unwrap(), digest(&b, true).unwrap());
    }
    #[test]
    fn workload_includes_host_schedule() {
        let graph = json!({"nodes":[{"name":"a"}]});
        let first = json!([{"event":"step.started","firing":1,"attempt":1}]);
        let second = json!([{"event":"step.started","firing":2,"attempt":1}]);
        assert_ne!(
            workload_digest(&graph, &first).unwrap(),
            workload_digest(&graph, &second).unwrap()
        );
    }
    #[test]
    fn rejects_missing_terminal_command() {
        let value = json!({"id":"missing-finish","input":{"graph":{"nodes":[{"name":"a"}]},"host_inputs":[{"event":"execution.started","execution_index":0}]},"expected":{"responses":[{"commands":[],"records":[{"event":"execution.started"}],"state":{"finished":true,"status":"success"}}],"terminal_status":"success"}});
        let mut coverage = Coverage::default();
        assert_eq!(
            inspect(value, &mut coverage),
            Err("terminal_command_mismatch")
        );
    }
    #[test]
    fn event_keys_require_ids_and_preserve_attempt_identity() {
        let execution = json!({"event":"admission.decided","decision_id":"execution_start"});
        let attempt = json!({"event":"admission.decided","decision_id":{"attempt_start":{"firing":1,"attempt":2}}});
        assert_eq!(
            event_key(&execution).as_deref(),
            Some("admission.decided:execution")
        );
        assert_eq!(
            event_key(&attempt).as_deref(),
            Some("admission.decided:1:2")
        );
        assert!(event_key(&json!({"event":"step.finished","firing":1})).is_none());
    }
}
