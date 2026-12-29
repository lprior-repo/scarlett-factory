#[path = "workflow_replay/dagrs_export.rs"]
mod dagrs_export;

use scarlett_runtime::workflow::journal::{MAX_AGGREGATE_BYTES, MAX_RECORDS};
use serde_json::Value;
use std::env;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::process::ExitCode;

fn read_records<R: Read>(reader: R) -> Result<Vec<Value>, String> {
    read_records_with_limit(reader, MAX_AGGREGATE_BYTES)
}

fn read_records_with_limit<R: Read>(reader: R, max_bytes: usize) -> Result<Vec<Value>, String> {
    let mut bytes = Vec::new();
    reader
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("could not read input: {error}"))?;
    if bytes.len() > max_bytes {
        return Err(format!(
            "input exceeds the 64 MiB limit ({max_bytes} bytes)"
        ));
    }
    let records: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("input is not valid JSON: {error}"))?;
    let Value::Array(records) = records else {
        return Err("input JSON must be one array of journal records".to_owned());
    };
    if records.len() > MAX_RECORDS {
        return Err(format!(
            "input contains {} records; the maximum is {MAX_RECORDS}",
            records.len()
        ));
    }
    Ok(records)
}

fn inspect_path(path: &Path) -> Result<Value, String> {
    let metadata =
        std::fs::metadata(path).map_err(|error| format!("could not access input: {error}"))?;
    if metadata.len() > MAX_AGGREGATE_BYTES as u64 {
        return Err(format!(
            "input exceeds the 64 MiB limit ({} bytes)",
            metadata.len()
        ));
    }
    let file = File::open(path).map_err(|error| format!("could not open input: {error}"))?;
    let records = read_records(file)?;
    scarlett_runtime::workflow::replay::inspect(&records)
        .map_err(|error| format!("workflow journal inspection failed: {error}"))
}

fn run(args: impl IntoIterator<Item = String>) -> Result<Value, String> {
    let mut args = args.into_iter();
    let program = args.next().unwrap_or_else(|| "workflow_replay".to_owned());
    let first = args.next().ok_or_else(|| {
        format!("usage: {program} [--dagrs <workflow-id> <run-id>] <records.json>")
    })?;
    if first == "--dagrs" {
        let workflow = args.next().ok_or_else(|| {
            format!("usage: {program} --dagrs <workflow-id> <run-id> <records.json>")
        })?;
        let run = args.next().ok_or_else(|| {
            format!("usage: {program} --dagrs <workflow-id> <run-id> <records.json>")
        })?;
        let path = args.next().ok_or_else(|| {
            format!("usage: {program} --dagrs <workflow-id> <run-id> <records.json>")
        })?;
        if args.next().is_some() {
            return Err(format!(
                "usage: {program} --dagrs <workflow-id> <run-id> <records.json>"
            ));
        }
        let records = read_records(
            File::open(&path).map_err(|error| format!("could not open input: {error}"))?,
        )?;
        let events = dagrs_export::export(&workflow, &run, &records)?;
        return serde_json::to_value(events)
            .map_err(|error| format!("could not encode Dagrs events: {error}"));
    }
    if args.next().is_some() {
        return Err(format!("usage: {program} <records.json>"));
    }
    inspect_path(Path::new(&first))
}

fn main() -> ExitCode {
    match run(env::args()) {
        Ok(inspection) => {
            if let Err(error) = serde_json::to_writer(io::stdout(), &inspection) {
                eprintln!("workflow_replay: could not write inspection: {error}");
                return ExitCode::FAILURE;
            }
            println!();
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("workflow_replay: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_RECORDS, read_records, read_records_with_limit, run};
    use scarlett_runtime::workflow::replay::inspect;
    use serde_json::{Value, json};
    use std::io::Cursor;

    #[test]
    fn dagrs_usage_requires_workflow_run_and_input() {
        let error = run(["workflow_replay", "--dagrs", "workflow"].map(str::to_owned))
            .expect_err("incomplete Dagrs invocation must fail");
        assert!(error.contains("--dagrs <workflow-id> <run-id> <records.json>"));
    }

    #[test]
    fn dagrs_usage_rejects_extra_arguments() {
        let error = run([
            "workflow_replay",
            "--dagrs",
            "workflow",
            "run",
            "records.json",
            "extra",
        ]
        .map(str::to_owned))
        .expect_err("extra Dagrs arguments must fail");
        assert!(error.contains("--dagrs <workflow-id> <run-id> <records.json>"));
    }

    #[test]
    fn reader_accepts_records_for_real_inspection() {
        let input = br#"[{"type":"admitted","version":"scarlett-v1","graph":[{"type":"sleep","id":"pause","duration":0}],"input":{}},{"type":"started","index":0},{"type":"completed","index":0,"output":{"ok":true}}]"#;
        let records = read_records(Cursor::new(input)).expect("records should parse");
        let inspection = inspect(&records).expect("records should inspect");
        assert_eq!(inspection["status"], "success");
        assert_eq!(inspection["completed"], 1);
        assert_eq!(inspection["result"]["ok"], true);
        assert_eq!(inspection["nextIndex"], Value::Null);
    }

    #[test]
    fn reader_rejects_non_array_json() {
        let error = read_records(Cursor::new(br#"{"type":"admitted"}"#))
            .expect_err("a record object is not an array");
        assert!(error.contains("one array"));
    }

    #[test]
    fn reader_rejects_more_than_maximum_records() {
        let records = vec![
            json!({"type":"admitted","version":"scarlett-v1","graph":[],"input":{}});
            MAX_RECORDS + 1
        ];
        let input = serde_json::to_vec(&records).expect("records should serialize");
        let error = read_records(Cursor::new(input)).expect_err("record count is bounded");
        assert!(error.contains("maximum"));
    }

    #[test]
    fn reader_rejects_more_than_maximum_bytes() {
        let error = read_records_with_limit(Cursor::new(vec![b'x'; 17]), 16)
            .expect_err("input size is bounded");
        assert!(error.contains("64 MiB"));
    }
}
