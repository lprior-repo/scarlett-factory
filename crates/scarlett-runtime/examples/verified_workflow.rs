use scarlett_runtime::workflow::native::slice::Slice;
use serde_json::{Value, json};
use std::env;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;

const MAX_TRACE_BYTES: usize = 1024 * 1024;

fn read_trace<R: Read>(reader: R) -> Result<Value, String> {
    let mut bytes = Vec::new();
    reader
        .take((MAX_TRACE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read input: {error}"))?;
    if bytes.len() > MAX_TRACE_BYTES {
        return Err("input exceeds the 1 MiB limit".to_owned());
    }
    serde_json::from_slice(&bytes).map_err(|error| format!("input is not valid JSON: {error}"))
}

fn inspect_path(path: &Path) -> Result<Value, String> {
    let metadata =
        std::fs::metadata(path).map_err(|error| format!("could not access input: {error}"))?;
    if metadata.len() > MAX_TRACE_BYTES as u64 {
        return Err("input exceeds the 1 MiB limit".to_owned());
    }
    let file = File::open(path).map_err(|error| format!("could not open input: {error}"))?;
    inspect_trace(read_trace(file)?)
}

fn inspect_trace(trace: Value) -> Result<Value, String> {
    let input_identity = trace
        .get("input_identity")
        .and_then(Value::as_str)
        .ok_or_else(|| "trace input_identity must be a non-empty string".to_owned())?;
    if input_identity.is_empty() {
        return Err("trace input_identity must be a non-empty string".to_owned());
    }
    let event_count = trace
        .get("events")
        .and_then(Value::as_array)
        .ok_or_else(|| "trace events must be an array".to_owned())?
        .len();
    let slice =
        Slice::replay(&trace).map_err(|error| format!("workflow replay failed: {error}"))?;
    Ok(json!({
        "mode": "shadow",
        "certificate": false,
        "ready": slice.ready(),
        "status": slice.status(),
        "event_count": event_count,
        "input_identity": input_identity,
    }))
}

fn run(args: impl IntoIterator<Item = String>) -> Result<Value, String> {
    let mut args = args.into_iter();
    let program = args
        .next()
        .unwrap_or_else(|| "verified_workflow".to_owned());
    let path = args
        .next()
        .ok_or_else(|| format!("usage: {program} <trace.json>"))?;
    if args.next().is_some() {
        return Err(format!("usage: {program} <trace.json>"));
    }
    inspect_path(Path::new(&path))
}

fn main() -> ExitCode {
    match run(env::args()) {
        Ok(output) => {
            if let Err(error) = serde_json::to_writer(io::stdout(), &output) {
                eprintln!("verified_workflow: could not write output: {error}");
                return ExitCode::FAILURE;
            }
            println!();
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("verified_workflow: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{inspect_trace, run};
    use serde_json::Value;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn success_trace() -> Value {
        serde_json::from_str(include_str!(
            "../../scarlett-core/examples/verified_slice_replay/synthetic_success.json"
        ))
        .expect("synthetic trace should parse")
    }

    fn temporary_path() -> std::path::PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock should be monotonic enough")
            .as_nanos();
        std::env::temp_dir().join(format!("verified-workflow-{nonce}.json"))
    }

    #[test]
    fn cli_replays_partial_fork_and_restart_trace() {
        let mut trace = success_trace();
        let events = trace["events"]
            .as_array_mut()
            .expect("events should be an array");
        events.truncate(12);
        let path = temporary_path();
        fs::write(
            &path,
            serde_json::to_vec(&trace).expect("trace should serialize"),
        )
        .expect("trace should write");
        let output = run([
            "verified_workflow".to_owned(),
            path.to_string_lossy().into_owned(),
        ])
        .expect("partial trace should replay");
        fs::remove_file(path).expect("trace should remove");
        assert_eq!(output["mode"], "shadow");
        assert_eq!(output["certificate"], false);
        assert_eq!(output["event_count"], 12);
        assert_eq!(output["input_identity"], "synthetic-success-complete");
        assert!(output["ready"].is_array());
    }

    #[test]
    fn replay_rejects_bad_event_identity() {
        let mut trace = success_trace();
        trace["events"][1]["input_identity"] = Value::String("wrong-input".to_owned());
        let error = inspect_trace(trace).expect_err("identity mismatch must fail replay");
        assert!(error.contains("replay"));
    }

    #[test]
    fn cli_rejects_missing_path() {
        let error = run(["verified_workflow".to_owned()]).expect_err("path is required");
        assert!(error.contains("usage:"));
    }
}
