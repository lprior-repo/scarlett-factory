use serde_json::Value;
use std::collections::HashSet;
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader};

const MAX_LINE: usize = 4 * 1024 * 1024;

fn simple_variant(value: &Value) -> bool {
    let Some(name) = value.as_str() else {
        return value.as_object().is_some_and(|object| !object.is_empty());
    };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.as_bytes()[0].is_ascii_alphabetic()
}

fn object_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    name: &str,
) -> Result<&'a Value, &'static str> {
    object.get(name).ok_or("missing_field")
}

fn array_field<'a>(
    object: &'a serde_json::Map<String, Value>,
    name: &str,
) -> Result<&'a Vec<Value>, &'static str> {
    object_field(object, name)?.as_array().ok_or("wrong_shape")
}

fn collection(value: &Value) -> bool {
    value.is_array() || value.is_object()
}

fn valid_state(value: &Value) -> Result<(bool, &str), &'static str> {
    let state = value.as_object().ok_or("missing_state")?;
    for name in ["nodes", "kv", "held_scopes", "errors"] {
        if !collection(object_field(state, name)?) {
            return Err("wrong_state_collection");
        }
    }
    let finished = object_field(state, "finished")?
        .as_bool()
        .ok_or("wrong_finished")?;
    let Some(status) = object_field(state, "status")?.as_str() else {
        if object_field(state, "status")?.is_null() && !finished {
            return Ok((false, ""));
        }
        return Err("wrong_status");
    };
    let normalized = normalize_status(status).ok_or("wrong_status")?;
    Ok((finished, normalized))
}

fn normalize_status(status: &str) -> Option<&str> {
    match status {
        "Success" | "success" => Some("success"),
        "Failed" | "failed" | "failure" => Some("failed"),
        "PartialSuccess" | "partial_success" => Some("partial_success"),
        "Skipped" | "skipped" => Some("skipped"),
        "Cancelled" | "Canceled" | "cancelled" | "canceled" => Some("cancelled"),
        "TimedOut" | "timed_out" => Some("timed_out"),
        _ => None,
    }
}

fn valid_trace(value: Value) -> Result<usize, &'static str> {
    let trace = value.as_object().ok_or("malformed_trace")?;
    let id = object_field(trace, "id")?.as_str().ok_or("wrong_field")?;
    let family = object_field(trace, "family")?
        .as_str()
        .ok_or("wrong_field")?;
    let kind = object_field(trace, "kind")?.as_str().ok_or("wrong_kind")?;
    if id.is_empty() || family.is_empty() || !matches!(kind, "run" | "fanout" | "splice") {
        return Err("wrong_field");
    }

    let input = object_field(trace, "input")?
        .as_object()
        .ok_or("missing_input")?;
    if !input_field_graph(input)? {
        return Err("wrong_graph");
    }
    let host_inputs = array_field(input, "host_inputs")?;
    if host_inputs.is_empty() || host_inputs.iter().any(|event| !simple_variant(event)) {
        return Err("invalid_events");
    }

    let expected = object_field(trace, "expected")?
        .as_object()
        .ok_or("missing_expected")?;
    let responses = array_field(expected, "responses")?;
    if responses.len() != host_inputs.len() {
        return Err("mismatched_counts");
    }
    let terminal_status = object_field(expected, "terminal_status")?;
    if !terminal_status.is_null() && !simple_variant(terminal_status) {
        return Err("wrong_terminal_status");
    }
    let mut final_state = (false, "");
    for response in responses {
        final_state = valid_response(response)?;
    }
    if terminal_status.is_null() {
        if final_state.0 {
            return Err("wrong_terminal_status");
        }
    } else if !final_state.0
        || terminal_status.as_str().and_then(normalize_status) != Some(final_state.1)
    {
        return Err("wrong_terminal_status");
    }
    Ok(responses.len())
}

fn input_field_graph(input: &serde_json::Map<String, Value>) -> Result<bool, &'static str> {
    let graph = input.get("graph").ok_or("wrong_graph")?;
    Ok(graph.is_object())
}

fn valid_response(value: &Value) -> Result<(bool, &str), &'static str> {
    let response = value.as_object().ok_or("malformed_response")?;
    let records = array_field(response, "records")?;
    if records.is_empty() || records.iter().any(|record| !simple_variant(record)) {
        return Err("invalid_records");
    }
    let commands = array_field(response, "commands")?;
    if commands.iter().any(|command| !simple_variant(command)) {
        return Err("invalid_commands");
    }
    let state = object_field(response, "state")?;
    valid_state(state)
}

fn read_line_capped<R: BufRead>(reader: &mut R, line: &mut Vec<u8>) -> io::Result<Option<()>> {
    line.clear();
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            return Ok((!line.is_empty()).then_some(()));
        }
        let end = available
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(available.len(), |index| index + 1);
        if line
            .len()
            .checked_add(end)
            .is_none_or(|length| length > MAX_LINE)
        {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "line too large"));
        }
        let complete =
            end < available.len() || available.get(end.saturating_sub(1)) == Some(&b'\n');
        line.extend_from_slice(&available[..end]);
        reader.consume(end);
        if complete {
            return Ok(Some(()));
        }
    }
}

fn audit_with_seen<R: BufRead>(
    mut reader: R,
    seen: &mut HashSet<(String, String)>,
) -> Result<(usize, usize), &'static str> {
    let mut line = Vec::new();
    let mut cases = 0usize;
    let mut turns = 0usize;
    loop {
        let present = read_line_capped(&mut reader, &mut line).map_err(|_| "line_too_large")?;
        if present.is_none() {
            break;
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| "invalid_utf8")?
            .trim();
        if text.is_empty() {
            return Err("empty");
        }
        let value: Value = serde_json::from_str(text).map_err(|_| "invalid_json")?;
        let identity = trace_identity(&value)?;
        let turns_in_case = valid_trace(value)?;
        if !seen.insert(identity) {
            return Err("duplicate_trace_id");
        }
        turns = turns.checked_add(turns_in_case).ok_or("count_overflow")?;
        cases = cases.checked_add(1).ok_or("count_overflow")?;
    }
    if cases == 0 {
        return Err("empty");
    }
    Ok((cases, turns))
}

pub fn audit<R: BufRead>(reader: R) -> Result<(usize, usize), &'static str> {
    audit_with_seen(reader, &mut HashSet::new())
}

fn main() {
    let mut args = env::args().skip(1);
    let mut cases = 0usize;
    let mut turns = 0usize;
    let mut had_file = false;
    let mut seen = HashSet::new();
    for path in args.by_ref() {
        had_file = true;
        let result = File::open(path)
            .map(BufReader::new)
            .map_err(|_| "io")
            .and_then(|reader| audit_with_seen(reader, &mut seen));
        match result {
            Ok((file_cases, file_turns)) => {
                cases = match cases.checked_add(file_cases) {
                    Some(value) => value,
                    None => {
                        eprintln!("count_overflow");
                        std::process::exit(1);
                    }
                };
                turns = match turns.checked_add(file_turns) {
                    Some(value) => value,
                    None => {
                        eprintln!("count_overflow");
                        std::process::exit(1);
                    }
                };
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    }
    if !had_file {
        eprintln!("missing_input");
        std::process::exit(2);
    }
    println!("cases={cases} turns={turns}");
}

#[cfg(test)]
#[path = "audit_turns/tests.rs"]
mod tests;

#[cfg(test)]
mod duplicate_trace_tests {
    use super::audit;
    use std::io::Cursor;

    fn trace(id: &str, kind: &str) -> String {
        format!(
            r#"{{"id":"{id}","family":"unit","kind":"{kind}","input":{{"graph":{{"start":"end"}},"host_inputs":[{{"kind":"Start"}}]}},"expected":{{"responses":[{{"records":[{{"event":"HostInput"}}],"commands":[],"state":{{"nodes":{{}},"kv":{{}},"held_scopes":[],"errors":[],"status":"success","finished":true}}}}],"terminal_status":"success"}}}}"#
        )
    }

    #[test]
    fn rejects_duplicate_trace_ids_in_one_input() {
        let input = format!("{}\n{}\n", trace("same", "run"), trace("same", "run"));
        assert_eq!(audit(Cursor::new(input)).unwrap_err(), "duplicate_trace_id");
    }

    #[test]
    fn keeps_ids_distinct_across_kinds() {
        let input = format!("{}\n{}\n", trace("same", "run"), trace("same", "fanout"));
        assert_eq!(audit(Cursor::new(input)).unwrap(), (2, 2));
    }
}

fn trace_identity(value: &Value) -> Result<(String, String), &'static str> {
    let trace = value.as_object().ok_or("malformed_trace")?;
    let id = object_field(trace, "id")?.as_str().ok_or("wrong_field")?;
    let kind = object_field(trace, "kind")?.as_str().ok_or("wrong_kind")?;
    Ok((id.to_owned(), kind.to_owned()))
}
