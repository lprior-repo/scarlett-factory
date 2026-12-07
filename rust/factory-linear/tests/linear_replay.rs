//! Replays the captured Linear scenarios in `tests/fixtures/linear-replay.json`.

use factory_linear::error::LinearError;
use factory_linear::source_set::{
    Resume, decode_list_cursor, encode_list_cursor, source_set_fingerprint,
};

fn s(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

const MIXED_CURSOR: &str = "eyJ2IjoxLCJzb3VyY2VTZXQiOiI5OHE0eU5rLXdYUS1aeWRPTVFjLWU2dXppTFFaLUJuamw3ZjN6YllaWFRjIiwicHJvamVjdHMiOiJtb3JlIiwidGVhbXMiOiJtb3JlIn0";
const PROJECT_CURSOR: &str = "eyJ2IjoxLCJzb3VyY2VTZXQiOiJ3TkdWaTk1ZEt1SmtHSjhHcFZmQVhxNGFMOWNEbFRxTV9VSWtJRWZyeG1jIiwicHJvamVjdHMiOiJjdXItQSIsInRlYW1zIjpudWxsfQ";

#[test]
fn encode_reproduces_captured_mixed_cursor_byte_for_byte() {
    let sources = s(&["p1", "linear-team:t1"]);
    let encoded = encode_list_cursor(Some("more"), Some("more"), &sources, &sources);
    assert_eq!(encoded.as_deref(), Some(MIXED_CURSOR));
}

#[test]
fn decode_resumes_captured_mixed_cursor() -> Result<(), LinearError> {
    let sources = s(&["p1", "linear-team:t1"]);
    let state = decode_list_cursor(Some(MIXED_CURSOR), &sources, &sources)?;
    assert_eq!(state.projects, Resume::After("more".to_owned()));
    assert_eq!(state.teams, Resume::After("more".to_owned()));
    Ok(())
}

#[test]
fn decode_resumes_captured_project_only_cursor() -> Result<(), LinearError> {
    let sources = s(&["p1"]);
    let state = decode_list_cursor(Some(PROJECT_CURSOR), &sources, &sources)?;
    assert_eq!(state.projects, Resume::After("cur-A".to_owned()));
    assert_eq!(state.teams, Resume::Done);
    Ok(())
}

#[test]
fn foreign_source_set_cursor_is_invalid() {
    let other = s(&["p9"]);
    let result = decode_list_cursor(Some(PROJECT_CURSOR), &other, &other);
    assert_eq!(result.err(), Some(LinearError::InvalidCursor));
}

#[test]
fn garbage_cursor_is_invalid() {
    let sources = s(&["p1"]);
    let result = decode_list_cursor(Some("!!!not-a-cursor"), &sources, &sources);
    assert_eq!(result.err(), Some(LinearError::InvalidCursor));
}

#[test]
fn fresh_start_marks_empty_streams_done() -> Result<(), LinearError> {
    let sources = s(&["linear-team:t1"]);
    let state = decode_list_cursor(None, &sources, &sources)?;
    assert_eq!(state.projects, Resume::Done);
    assert_eq!(state.teams, Resume::Start);
    Ok(())
}

#[test]
fn fingerprint_is_order_and_duplicate_insensitive() {
    let a = source_set_fingerprint(&s(&["p1", "p1", "linear-team:t1"]), &s(&["p1"]));
    let b = source_set_fingerprint(&s(&["linear-team:t1", "p1"]), &s(&["p1"]));
    assert_eq!(a, b);
}
