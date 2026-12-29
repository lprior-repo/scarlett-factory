use scarlett_flow::engine::*;
use scarlett_flow::graph::*;
use scarlett_flow::ids::{EdgeId, FiringId, NodeId, ScopeId};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::File;
use std::io::{BufRead, BufReader};

const MAX_LINE: usize = 8 * 1024 * 1024;
pub(crate) type Res<T> = Result<T, String>;

pub(crate) struct Translator {
    pub(crate) edges: Vec<u32>,
    pub(crate) virtuals: Vec<u32>,
    pub(crate) fan: bool,
    pub(crate) exprs: Vec<Value>,
}

impl Translator {
    pub(crate) fn read(&self, wire: u32) -> Res<EdgeId> {
        if wire == u32::MAX {
            return Err("synthetic sentinel is not a wire edge".into());
        }
        self.edges
            .iter()
            .position(|value| *value == wire)
            .map(|index| EdgeId::new(index as u32))
            .ok_or_else(|| format!("unknown wire edge {wire}"))
    }
    pub(crate) fn wire(&self, edge: EdgeId) -> Res<u32> {
        self.edges
            .get(edge.as_usize())
            .copied()
            .ok_or_else(|| format!("unknown physical edge {}", edge.get()))
    }
    pub(crate) fn synthetic(&self, node: NodeId) -> Res<u32> {
        self.virtuals
            .get(node.as_usize())
            .copied()
            .ok_or_else(|| format!("unknown synthetic node {}", node.get()))
    }
    pub(crate) fn token_edge(&self, edge: EdgeId, target: NodeId, from: FiringId) -> Res<u32> {
        if from.get() == 0 {
            let expected = u32::MAX.saturating_sub(target.get());
            if edge.get() != expected {
                return Err(format!(
                    "invalid synthetic edge {} for node {}",
                    edge.get(),
                    target.get()
                ));
            }
            self.synthetic(target)
        } else {
            self.wire(edge)
        }
    }
}

#[path = "shared_turns/commands.rs"]
mod commands;
#[path = "shared_turns/fan.rs"]
mod fan;
#[path = "shared_turns/graph.rs"]
mod graph;
#[path = "shared_turns/host.rs"]
mod host;
#[path = "shared_turns/indexed.rs"]
mod indexed;
#[path = "shared_turns/records.rs"]
mod records;
#[path = "shared_turns/state.rs"]
mod state;

#[derive(Deserialize)]
struct Case {
    id: String,
    family: String,
    kind: String,
    input: Value,
    expected: Value,
}

struct BoundedLines {
    reader: BufReader<File>,
    done: bool,
}

impl BoundedLines {
    fn open(path: &str) -> Res<Self> {
        let file = File::open(path).map_err(|e| e.to_string())?;
        Ok(Self {
            reader: BufReader::new(file),
            done: false,
        })
    }
}

impl Iterator for BoundedLines {
    type Item = Res<String>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let mut bytes = Vec::new();
        loop {
            let (part_len, has_newline) = match self.reader.fill_buf() {
                Ok(buffer) if buffer.is_empty() => {
                    self.done = true;
                    if bytes.is_empty() {
                        return None;
                    }
                    return Some(String::from_utf8(bytes).map_err(|_| "invalid utf8".to_owned()));
                }
                Ok(buffer) => match buffer.iter().position(|byte| *byte == b'\n') {
                    Some(position) => (position + 1, true),
                    None => (buffer.len(), false),
                },
                Err(error) => {
                    self.done = true;
                    return Some(Err(error.to_string()));
                }
            };
            if bytes
                .len()
                .checked_add(part_len)
                .is_none_or(|size| size > MAX_LINE)
            {
                self.done = true;
                return Some(Err("line too large".into()));
            }
            let buffer = match self.reader.fill_buf() {
                Ok(buffer) => buffer,
                Err(error) => {
                    self.done = true;
                    return Some(Err(error.to_string()));
                }
            };
            bytes.extend_from_slice(&buffer[..part_len]);
            self.reader.consume(part_len);
            if has_newline {
                return Some(String::from_utf8(bytes).map_err(|_| "invalid utf8".to_owned()));
            }
        }
    }
}

fn run(path: &str, kind: &str, sidecar: Option<&str>) -> Res<()> {
    let mut metadata = BTreeMap::new();
    if kind == "fanout" {
        let path = sidecar.ok_or("--fan-inputs required")?;
        for line in BoundedLines::open(path)? {
            let line = line?;
            if line.trim().is_empty() {
                return Err("empty fan input line".into());
            }
            let value: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            let id = value
                .get("id")
                .and_then(Value::as_str)
                .ok_or("fan input id")?;
            let key = id.to_owned();
            if metadata.contains_key(&key) {
                return Err(format!("duplicate fan input {key}"));
            }
            metadata.insert(key, value);
        }
    }
    let mut total = 0usize;
    let mut passed = 0usize;
    let mut seen_cases = BTreeSet::new();
    for (line_no, line) in BoundedLines::open(path)?.enumerate() {
        let line = line?;
        if line.trim().is_empty() {
            return Err(format!("line {} empty", line_no + 1));
        }
        let mut case: Case =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        if case.kind != kind {
            continue;
        }
        if case.id.is_empty() || case.family.is_empty() {
            return Err(format!("line {} missing id or family", line_no + 1));
        }
        if seen_cases.contains(&case.id) {
            return Err(format!("duplicate case {}", case.id));
        }
        total += 1;
        if kind == "fanout" && !metadata.contains_key(&case.id) {
            return Err(format!("missing fan input {}", case.id));
        }
        let case_result: Res<bool> = (|| {
            let graph = if kind == "fanout" {
                metadata
                    .get_mut(&case.id)
                    .and_then(|meta| meta.get_mut("input"))
                    .and_then(Value::as_object_mut)
                    .and_then(|input| input.remove("graph"))
                    .ok_or("fan graph")?
            } else {
                case.input
                    .as_object_mut()
                    .and_then(|input| input.remove("graph"))
                    .ok_or("graph")?
            };
            let graph_case = serde_json::json!({"input": {"graph": graph}});
            let (graph_value, translator) = if kind == "fanout" {
                fan::load(&graph_case).map_err(|error| classify_error("graph load", &error))?
            } else {
                graph::load(&graph_case).map_err(|error| classify_error("graph load", &error))?
            };
            let checked = scarlett_flow::check::check(graph_value).map_err(|issues| {
                let detail = issues
                    .iter()
                    .map(|issue| match issue.node {
                        Some(node) => format!("{}@{}", issue.code, node.get()),
                        None => issue.code.to_owned(),
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                format!("case {} graph check failed: {}", case.id, detail)
            })?;
            let mut state = scarlett_flow::engine::start(checked);
            let mut out = Out::default();
            let inputs = case
                .input
                .get("host_inputs")
                .and_then(Value::as_array)
                .ok_or("host_inputs")?;
            let responses = case
                .expected
                .get("responses")
                .and_then(Value::as_array)
                .ok_or("responses")?;
            if inputs.is_empty() || inputs.len() != responses.len() {
                return Err(format!("{} response count", case.id));
            }
            let mut base = 0u64;
            let mut translator = translator;
            let mut ok = true;
            let mut first_mismatch: Option<String> = None;
            let mut finish_count = 0usize;
            let mut finish_status: Option<RunStatus> = None;
            let mut finish_issued = false;
            let mut restart_applied: Option<usize> = None;
            for (index, (input, expected)) in inputs.iter().zip(responses).enumerate() {
                let event = match host::event(input, &translator) {
                    Ok(event) => event,
                    Err(error) => {
                        if first_mismatch.is_none() {
                            first_mismatch = Some(format!(
                                "turn={index} path=host_input: {}",
                                classify_error("host event", &error)
                            ));
                        }
                        ok = false;
                        break;
                    }
                };
                let (next, next_out) = apply(state, event, out);
                state = next;
                out = next_out;
                if let Err(error) = records::compare(
                    &out.records,
                    expected.get("records").ok_or("records")?,
                    input,
                    &state,
                    &mut translator,
                    base,
                ) {
                    if first_mismatch.is_none() {
                        first_mismatch =
                            Some(format!("turn={index} path=records: {}", redact(&error)));
                    }
                    ok = false;
                }
                for (record_index, record) in out.records.iter().enumerate() {
                    if let Record::Applied {
                        edge: Some(edge), ..
                    } = record
                    {
                        if state
                            .live()
                            .graph()
                            .edges
                            .get(edge.as_usize())
                            .is_some_and(|edge| edge.restart)
                        {
                            restart_applied = Some(record_index);
                        }
                    }
                }
                if let Err(error) = commands::compare(
                    &out.commands,
                    expected.get("commands").ok_or("commands")?,
                    &state,
                    &translator,
                    restart_applied
                        .map(|index| std::slice::from_ref(&out.records[index]))
                        .unwrap_or(&[]),
                ) {
                    if first_mismatch.is_none() {
                        first_mismatch =
                            Some(format!("turn={index} path=commands: {}", redact(&error)));
                    }
                    ok = false;
                }
                if let Err(error) = state::compare(&state, expected.get("state").ok_or("state")?) {
                    if first_mismatch.is_none() {
                        first_mismatch =
                            Some(format!("turn={index} path=state: {}", redact(&error)));
                    }
                    ok = false;
                }
                let actual_status = match state.status() {
                    RunStatus::Success => "success",
                    RunStatus::Failed => "failed",
                    RunStatus::Cancelled => "cancelled",
                };
                if let Some(expected_status) = expected.get("status") {
                    let expected_status = expected_status
                        .as_str()
                        .ok_or_else(|| format!("{} turn {} status must be text", case.id, index))?;
                    let expected_status = match expected_status {
                        "Success" => "success",
                        "Failed" => "failed",
                        "Cancelled" => "cancelled",
                        other => other,
                    };
                    if expected_status != actual_status {
                        if first_mismatch.is_none() {
                            first_mismatch = Some(format!("turn={index} path=status"));
                        }
                        ok = false;
                    }
                }
                for command in &out.commands {
                    if let Command::Finish { status, .. } = command {
                        finish_count = finish_count.saturating_add(1);
                        finish_status = Some(*status);
                        finish_issued = true;
                    }
                }
                if finish_count > 1 {
                    if first_mismatch.is_none() {
                        first_mismatch = Some(format!("turn={index} path=commands.finish_count"));
                    }
                    ok = false;
                }
                if let Some(expected_finished) = expected.get("finished") {
                    let expected_finished = expected_finished.as_bool().ok_or_else(|| {
                        format!("{} turn {} finished must be boolean", case.id, index)
                    })?;
                    if expected_finished != state.finished() {
                        if first_mismatch.is_none() {
                            first_mismatch = Some(format!("turn={index} path=finished"));
                        }
                        ok = false;
                    }
                }
                base = base.saturating_add(
                    out.records
                        .iter()
                        .filter(|record| !matches!(record, Record::Error(_)))
                        .count() as u64,
                );
            }
            let terminal = match case.expected.get("terminal_status") {
                Some(value) => value,
                None => {
                    if first_mismatch.is_none() {
                        first_mismatch = Some("terminal status missing".to_owned());
                    }
                    ok = false;
                    &Value::Null
                }
            };
            let expected_status = terminal.as_str().map(|value| match value {
                "Success" => "success",
                "Failed" => "failed",
                "Cancelled" => "cancelled",
                other => other,
            });
            let finish_wire_status = finish_status.map(|status| match status {
                RunStatus::Success => "success",
                RunStatus::Failed => "failed",
                RunStatus::Cancelled => "cancelled",
            });
            let terminal_ok = if terminal.is_null() {
                !state.finished() && !finish_issued
            } else {
                state.finished()
                    && finish_issued
                    && finish_count == 1
                    && expected_status == finish_wire_status
            };
            if !terminal_ok {
                if first_mismatch.is_none() {
                    let reason = if terminal.is_null() {
                        "terminal status contradicted null"
                    } else if !state.finished() || !finish_issued {
                        "terminal status contradicted unfinished state"
                    } else {
                        "terminal status contradicted finish metadata"
                    };
                    first_mismatch = Some(reason.to_owned());
                }
                ok = false;
            }
            if let Some(mismatch) = first_mismatch {
                eprintln!("case {} failed: mismatch {}", redact(&case.id), mismatch);
            }
            Ok(ok)
        })();
        match case_result {
            Ok(true) => passed += 1,
            Ok(false) => {}
            Err(error) => eprintln!("case {} failed: {}", redact(&case.id), redact(&error)),
        }
        seen_cases.insert(std::mem::take(&mut case.id));
    }
    if kind == "fanout" && total != metadata.len() {
        return Err("unused fan input metadata".into());
    }
    if total == 0 {
        return Err("no matching cases".into());
    }
    eprintln!("kind={kind} passed={passed} total={total}");
    if passed != total {
        return Err(format!("{passed}/{total} cases passed"));
    }
    Ok(())
}

fn classify_error(stage: &str, error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    let reason_code = if lower.contains("unsupported") && lower.contains("event") {
        "unsupported_event"
    } else if lower.contains("unknown event") || lower.contains("event tag") {
        "unsupported_event"
    } else if lower.contains("control") && lower.contains("request") {
        "control_request"
    } else if lower.contains("control") && lower.contains("target") {
        "control_target"
    } else if lower.contains("progress") && lower.contains("payload") {
        "progress_payload"
    } else if lower.contains("outcome") && lower.contains("tag") {
        "outcome_tag"
    } else if lower.contains("admission") && lower.contains("trace") {
        "admission_trace"
    } else if (lower.contains("route") || lower.contains("routing")) && lower.contains("trace") {
        "route_trace"
    } else if lower.contains("decision") && (lower.contains("id") || lower.contains("identifier")) {
        "decision_id"
    } else if lower.contains("status") && (lower.contains("encoding") || lower.contains("invalid")) {
        "status_encoding"
    } else if lower.contains("trace") && (lower.contains("nonempty") || lower.contains("non-empty") || lower.contains("must be empty")) {
        "nonempty_trace"
    } else if lower.contains("draw") {
        "invalid_draw"
    } else if lower.contains("admission") {
        "invalid_admission"
    } else if lower.contains("routing") || lower.contains("route") {
        "invalid_routing"
    } else if lower.contains("outcome") {
        "invalid_outcome"
    } else if lower.contains("firing") {
        "invalid_firing"
    } else if lower.contains("entry") {
        "invalid_entry"
    } else if lower.contains("progress") {
        "invalid_progress"
    } else if lower.contains("scope") {
        "invalid_scope"
    } else if lower.contains("prior_firings") || lower.contains("prior firings") {
        "invalid_prior_firings"
    } else if lower.contains("missing") && lower.contains("field") {
        "missing_field"
    } else if lower.contains("graph") && (lower.contains("unsupported") || lower.contains("invalid")) {
        "unsupported_graph"
    } else if lower.contains("guard") {
        "guard_decoding"
    } else if lower.contains("retry") {
        "malformed_retry"
    } else if lower.contains("edge") {
        "invalid_edge_lookup"
    } else if lower.contains("tag") || lower.contains("unsupported") {
        "unsupported_tag"
    } else if lower.contains("shape") || lower.contains("array") || lower.contains("object") {
        "bad_shape"
    } else {
        "other_error"
    };
    format!("{stage}: reason_code={reason_code}")
}

fn redact(error: &str) -> String {
    error.chars().take(240).collect()
}

fn main() {
    let mut args = env::args().skip(1);
    let mut kind = None;
    let mut sidecar = None;
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--kind" => kind = args.next(),
            "--fan-inputs" => sidecar = args.next(),
            _ if path.is_none() => path = Some(arg),
            _ => {
                eprintln!("unexpected argument");
                std::process::exit(2);
            }
        }
    }
    let result = match (kind.as_deref(), path.as_deref()) {
        (Some("run"), Some(path)) => run(path, "run", None),
        (Some("fanout"), Some(path)) => run(path, "fanout", sidecar.as_deref()),
        (Some(other), _) => Err(format!("unknown kind {other}")),
        _ => Err("usage: shared_turns --kind run|fanout [--fan-inputs PATH] CORPUS".into()),
    };
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translator() -> Translator {
        Translator {
            edges: Vec::new(),
            virtuals: vec![0],
            fan: false,
            exprs: Vec::new(),
        }
    }

    fn graph_state() -> Res<State> {
        let mut graph = Graph::default();
        graph.nodes.push(Node::new("noop"));
        graph.entries.push(NodeId::new(0));
        let checked =
            scarlett_flow::check::check(graph).map_err(|issues| issues.len().to_string())?;
        Ok(scarlett_flow::engine::start(checked))
    }

    #[test]
    fn retry_elapsed_round_trips_public_wire_without_attempt_drift() -> Res<()> {
        let wire = serde_json::json!({"event":"retry.elapsed","firing":35219,"next_attempt":2});
        let t = translator();
        let event = host::event(&wire, &t)?;
        assert_eq!(
            event,
            Event::Elapsed {
                firing: FiringId::new(35219),
                attempt: 1
            }
        );
        let mut t = t;
        assert!(
            records::compare(
                &[Record::Host(event)],
                &serde_json::json!([wire]),
                &Value::Null,
                &graph_state()?,
                &mut t,
                0
            )
            .is_ok()
        );
        Ok(())
    }

    #[test]
    fn retry_elapsed_rejects_zero_next_attempt() -> Res<()> {
        let wire = serde_json::json!({"event":"retry.elapsed","firing":35219,"next_attempt":0});
        assert!(host::event(&wire, &translator()).is_err());
        Ok(())
    }

    #[test]
    fn stale_retry_elapsed_is_state_diagnostic_without_external_record() -> Res<()> {
        let (state, out) = apply(
            graph_state()?,
            Event::Elapsed {
                firing: FiringId::new(35219),
                attempt: 1,
            },
            Out::default(),
        );
        assert_eq!(
            out.records
                .iter()
                .filter(|record| matches!(record, Record::Host(_)))
                .count(),
            1
        );
        assert_eq!(
            out.records
                .iter()
                .filter(|record| matches!(record, Record::Error(_)))
                .count(),
            1
        );
        assert!(
            state
                .errors()
                .iter()
                .any(|error| *error == ErrorKind::UnknownFiring)
        );
        Ok(())
    }
}
