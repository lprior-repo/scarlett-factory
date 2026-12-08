//! Replays `fixtures/pull_request_source_capture.jsonl` (captured from the original JS under Node
//! 20) against `pull_request_source::is_repository_pull_request`.

use factory_reconcile::pull_request_source::{ExternalIdNotText, is_repository_pull_request};
use serde_json::Value;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error>>;

const FIXTURE: &str = include_str!("fixtures/pull_request_source_capture.jsonl");

#[test]
fn is_repository_pull_request_matches_js() -> TestResult {
    let mut checked = 0_usize;
    let mut thrown = 0_usize;
    for line in FIXTURE.lines().filter(|line| !line.is_empty()) {
        let row: Value = serde_json::from_str(line)?;
        let input = row.get("input").ok_or("missing input")?;
        let source = input.get("source").ok_or("missing source")?;
        let repository_id = input
            .get("repositoryId")
            .and_then(Value::as_i64)
            .ok_or("missing repositoryId")?;
        let full_name = input
            .get("repositoryFullName")
            .and_then(Value::as_str)
            .ok_or("missing repositoryFullName")?;
        let number = input
            .get("pullRequestNumber")
            .and_then(Value::as_u64)
            .ok_or("missing pullRequestNumber")?;
        let actual = is_repository_pull_request(source, repository_id, full_name, number);
        let output = row.get("output").ok_or("missing output")?;
        match output {
            Value::Bool(expected) => assert_eq!(actual, Ok(*expected), "input {input}"),
            Value::Object(_) => {
                assert_eq!(actual, Err(ExternalIdNotText), "input {input}");
                thrown += 1;
            }
            other => return Err(format!("unexpected output {other}").into()),
        }
        checked += 1;
    }
    assert_eq!(checked, 168, "fixture rows");
    assert_eq!(thrown, 28, "rows where JS throws");
    Ok(())
}
