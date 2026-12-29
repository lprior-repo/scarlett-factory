use super::audit;
use std::io::Cursor;

fn case(responses: &str, hosts: &str) -> String {
    format!(
        r#"{{"id":"case-1","family":"unit","kind":"run","input":{{"graph":{{"start":"end"}},"host_inputs":[{hosts}]}},"expected":{{"responses":[{responses}],"terminal_status":"success"}}}}"#
    )
}

fn response(records: &str) -> String {
    format!(
        r#"{{"records":[{records}],"commands":[],"state":{{"nodes":{{}},"kv":{{}},"held_scopes":[],"errors":[],"status":"success","finished":true}}}}"#
    )
}

fn valid() -> String {
    case(&response(r#"{"event":"HostInput"}"#), r#"{"kind":"Start"}"#)
}

#[test]
fn counts_multi_turn_cases() {
    let first = response(r#"{"event":"HostInput"}"#);
    let second = response(r#"{"event":"HostInput"}"#);
    let input = format!(
        "{}\n{}\n",
        case(
            &format!("{first},{second}"),
            r#"{"kind":"Start"},{"kind":"Answer"}"#
        ),
        valid()
    );
    assert_eq!(audit(Cursor::new(input)).unwrap(), (2, 3));
}

#[test]
fn rejects_empty_and_response_mismatch() {
    assert_eq!(audit(Cursor::new(Vec::<u8>::new())).unwrap_err(), "empty");
    assert_eq!(
        audit(Cursor::new(case("", r#"{"kind":"Start"}"#))).unwrap_err(),
        "mismatched_counts"
    );
    assert_eq!(
        audit(Cursor::new(case(
            &response(r#"{"event":"HostInput"}"#),
            r#"{"kind":"Start"},{"kind":"Extra"}"#
        )))
        .unwrap_err(),
        "mismatched_counts"
    );
}

#[test]
fn rejects_missing_graph_debug_text_and_incomplete_state() {
    let no_graph = valid().replace(r#""graph":{"start":"end"},"#, "");
    assert_eq!(audit(Cursor::new(no_graph)).unwrap_err(), "wrong_graph");
    let debug = valid().replace(r#"{"event":"HostInput"}"#, r#""HostInput { node: start }""#);
    assert_eq!(audit(Cursor::new(debug)).unwrap_err(), "invalid_records");
    let missing_record = valid().replace(r#""records":[{"event":"HostInput"}]"#, r#""records":[]"#);
    assert_eq!(
        audit(Cursor::new(missing_record)).unwrap_err(),
        "invalid_records"
    );
    let missing_turn_data =
        valid().replace(r#""records":[{"event":"HostInput"}]"#, r#""records":[{}]"#);
    assert_eq!(
        audit(Cursor::new(missing_turn_data)).unwrap_err(),
        "invalid_records"
    );
    let missing_state = valid().replace(
        r#","state":{"nodes":{},"kv":{},"held_scopes":[],"errors":[],"status":"success","finished":true}"#,
        "",
    );
    assert!(audit(Cursor::new(missing_state)).is_err());
    let missing_state_field = valid().replace(r#""nodes":{},"#, "");
    assert_eq!(
        audit(Cursor::new(missing_state_field)).unwrap_err(),
        "missing_field"
    );
    let unfinished_terminal = valid().replace(r#""finished":true"#, r#""finished":false"#);
    assert!(audit(Cursor::new(unfinished_terminal)).is_err());
    let valid_null_unfinished = valid()
        .replace(
            r#""terminal_status":"success""#,
            r#""terminal_status":null"#,
        )
        .replace(
            r#""status":"success","finished":true"#,
            r#""status":null,"finished":false"#,
        );
    assert_eq!(audit(Cursor::new(valid_null_unfinished)).unwrap(), (1, 1));
    let finished_null_status = valid().replace(r#""status":"success""#, r#""status":null"#);
    assert!(audit(Cursor::new(finished_null_status)).is_err());
    let missing_status = valid().replace(r#""status":"success","#, "");
    assert!(audit(Cursor::new(missing_status)).is_err());
    let null_finished = valid().replace(r#""finished":true"#, r#""finished":null"#);
    assert_eq!(
        audit(Cursor::new(null_finished)).unwrap_err(),
        "wrong_finished"
    );
    let missing_finished = valid().replace(r#","finished":true"#, "");
    assert_eq!(
        audit(Cursor::new(missing_finished)).unwrap_err(),
        "missing_field"
    );
}

#[test]
fn enforces_workflow_status_and_terminal_consistency() {
    let unknown_status = valid().replace(r#""status":"success""#, r#""status":"mystery""#);
    assert!(audit(Cursor::new(unknown_status)).is_err());

    let unfinished_terminal = valid().replace(r#""finished":true"#, r#""finished":false"#);
    assert!(audit(Cursor::new(unfinished_terminal)).is_err());

    let mismatched_terminal = valid().replace(
        r#""terminal_status":"success""#,
        r#""terminal_status":"failure""#,
    );
    assert!(audit(Cursor::new(mismatched_terminal)).is_err());

    let unfinished = valid()
        .replace(
            r#""terminal_status":"success""#,
            r#""terminal_status":null"#,
        )
        .replace(
            r#""status":"success","finished":true"#,
            r#""status":"success","finished":false"#,
        );
    assert_eq!(audit(Cursor::new(unfinished)).unwrap(), (1, 1));
}

#[test]
fn accepts_structured_unit_names() {
    let input = case(&response(r#"{"name":"HostInput"}"#), r#"{"name":"Start"}"#);
    assert_eq!(audit(Cursor::new(input)).unwrap(), (1, 1));
}

#[test]
fn rejects_lines_over_four_mib() {
    let oversized = format!("{}\n", "x".repeat(4 * 1024 * 1024));
    assert_eq!(audit(Cursor::new(oversized)).unwrap_err(), "line_too_large");
}
