use super::{
    CardRow, ReviewVerdictError, contract_work_item, normalize_findings, primary_source,
    reviewed_pull_request_number,
};
use serde_json::{Value, json};

fn card(metadata: Value, sources: Vec<Value>) -> CardRow {
    let source_metadata =
        match primary_source(&sources).and_then(|source| source.get("metadata")) {
            Some(value) => value.clone(),
            None => json!({}),
        };
    CardRow {
        id: "card".into(),
        project: "project".into(),
        board: "work".into(),
        stages: vec!["review".into()],
        metadata,
        revision: 1,
        parent_work_item_id: None,
        source_metadata,
        sources,
    }
}

fn source(source_type: &str, number: i64, provider: &str, role: &str) -> Value {
    json!({
        "source_type": source_type,
        "provider": provider,
        "integration_id": provider,
        "external_id": format!("{source_type}:{number}"),
        "workspace_id": null,
        "role": role,
        "state": "open",
        "metadata": {"githubPullRequestNumber": number}
    })
}

fn pull_request(number: i64, provider: &str, role: &str) -> Value {
    source("pull-request", number, provider, role)
}

fn issue(provider: &str) -> Value {
    source("issue", 0, provider, "origin")
}

#[test]
fn pointer_selects_the_reviewed_attached_pull_request() {
    let card = card(
        json!({"openPullRequestNumber": 12}),
        vec![
            issue("github"),
            pull_request(11, "github", "attached"),
            pull_request(12, "github", "attached"),
        ],
    );
    assert_eq!(reviewed_pull_request_number(&card), Some(12));
}

#[test]
fn a_typed_card_records_the_replacement_not_its_closed_first_pull_request() {
    let mut closed = pull_request(1207, "github", "attached");
    closed["state"] = json!("closed");
    let card = card(
        json!({"openPullRequestNumber": 1208}),
        vec![closed, pull_request(1208, "github", "attached")],
    );
    assert_eq!(reviewed_pull_request_number(&card), Some(1208));
}

#[test]
fn untrusted_attached_pull_request_is_not_selected_without_pointer() {
    let card = card(
        json!({"untrustedPullRequests": ["github:pull-request:11"]}),
        vec![
            issue("github"),
            pull_request(11, "github", "attached"),
            pull_request(12, "github", "attached"),
        ],
    );
    assert_eq!(reviewed_pull_request_number(&card), Some(12));
}

#[test]
fn findings_trim_and_truncate_at_utf16_boundary() {
    let unchanged = normalize_findings(Some("  findings  "));
    assert!(matches!(unchanged, Ok(Some(findings)) if findings == "findings"));
    let input = format!("{}x", "😀".repeat(10_000));
    let truncated = normalize_findings(Some(&input))
        .expect("valid findings")
        .expect("present");
    assert_eq!(truncated.encode_utf16().count(), 20_000);
    assert!(truncated.ends_with('…'));
    assert!(matches!(
        normalize_findings(Some(" \t\n ")),
        Err(ReviewVerdictError::InvalidFindings)
    ));
}

#[test]
fn contract_projection_keeps_stored_source_id_for_trust_keys() {
    let source = issue("github");
    let untrusted = pull_request(11, "github", "attached");
    let trusted = pull_request(12, "github", "attached");
    let card = card(
        json!({"untrustedPullRequests": ["github:pull-request:11"]}),
        vec![source, untrusted, trusted],
    );
    let item = contract_work_item(&card);
    assert_eq!(
        item["workItem"]["sources"][1]["externalId"],
        "pull-request:11"
    );
    assert_eq!(reviewed_pull_request_number(&card), Some(12));
    assert_eq!(item["source"], "github-issue");
}
