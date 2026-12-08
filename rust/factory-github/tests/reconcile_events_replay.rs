#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers fail loudly on malformed fixtures"
)]
//! Replays the reconciliation builders against rows captured from the original JS
//! (`integrations/github/rules.js`). Capture method: see rust/MAP.md ("factory-github").

use factory_github::js::json_number;
use factory_github::reconcile_events::{
    AttachedSource, ExternalSource, IssueState, ListedPullRequest, PullRequestState, ReconcileItem,
    Reconciliation, Repository, attached_pull_request_number, listed_pull_request_state,
    polled_pull_request_event, pull_request_payload, reconcilable_issue_number,
    reconcilable_pull_request_number, reconciled_closed_event, reconciled_issue_closed_event,
    reconciled_issue_opened_event, reconciled_issue_relabeled_event,
    reconciled_pull_request_metadata, reconciled_pull_request_opened_event,
    reconciled_pull_request_outcome, same_strings,
};
use serde_json::Value;

const FIXTURES: &str = include_str!("fixtures/github_reconcile_events.jsonl");

fn text(value: &Value) -> Option<String> {
    value.as_str().map(str::to_owned)
}

fn text_list(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect()
}

fn number(value: &Value) -> f64 {
    value.as_f64().expect("fixture number")
}

fn number_or_null(value: Option<f64>) -> Value {
    value.map_or(Value::Null, json_number)
}

fn repository(value: &Value) -> Repository {
    Repository {
        id: number(&value["id"]),
        installation_id: number(&value["installationId"]),
        full_name: value["fullName"].as_str().expect("fullName").to_owned(),
    }
}

fn external_source(value: &Value) -> Option<ExternalSource> {
    value.is_object().then(|| ExternalSource {
        source_type: value["type"].as_str().unwrap_or_default().to_owned(),
        url: text(&value["url"]),
        external_id: text(&value["externalId"]),
    })
}

fn reconcile_item(value: &Value) -> ReconcileItem {
    ReconcileItem {
        external_source: external_source(&value["externalSource"]),
        github_repository_id: value["workItem"]["metadata"]["githubRepositoryId"].as_f64(),
    }
}

fn attached_source(value: &Value) -> AttachedSource {
    AttachedSource {
        integration_id: value["integrationId"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        url: text(&value["url"]),
        external_id: text(&value["externalId"]),
    }
}

fn listed_pull_request(value: &Value) -> ListedPullRequest {
    ListedPullRequest {
        id: number(&value["id"]),
        title: value["title"].as_str().unwrap_or_default().to_owned(),
        url: value["url"].as_str().unwrap_or_default().to_owned(),
        assignees: text_list(&value["assignees"]),
        requested_reviewers: text_list(&value["requestedReviewers"]),
        labels: text_list(&value["labels"]),
        head_branch: value["headBranch"].as_str().unwrap_or_default().to_owned(),
        base_branch: value["baseBranch"].as_str().unwrap_or_default().to_owned(),
        author: text(&value["author"]),
        created_at: text(&value["createdAt"]),
        head_sha: text(&value["headSha"]),
        updated_at: text(&value["updatedAt"]),
    }
}

fn pull_request_state(value: &Value) -> PullRequestState {
    PullRequestState {
        number: number(&value["number"]),
        title: value["title"].as_str().unwrap_or_default().to_owned(),
        url: value["url"].as_str().unwrap_or_default().to_owned(),
        state: value["state"].as_str().unwrap_or_default().to_owned(),
        draft: value["draft"].as_bool().unwrap_or(false),
        merged: value["merged"].as_bool().unwrap_or(false),
        assignees: text_list(&value["assignees"]),
        requested_reviewers: text_list(&value["requestedReviewers"]),
        labels: text_list(&value["labels"]),
        head_branch: value["headBranch"].as_str().unwrap_or_default().to_owned(),
        base_branch: value["baseBranch"].as_str().unwrap_or_default().to_owned(),
        author: text(&value["author"]),
        created_at: text(&value["createdAt"]),
        head_sha: text(&value["headSha"]),
        updated_at: text(&value["updatedAt"]),
    }
}

fn issue_state(value: &Value) -> IssueState {
    IssueState {
        title: value["title"].as_str().unwrap_or_default().to_owned(),
        url: value["url"].as_str().unwrap_or_default().to_owned(),
        state_reason: text(&value["stateReason"]),
        created_at: text(&value["createdAt"]),
        updated_at: text(&value["updatedAt"]),
        author: text(&value["author"]),
        assignees: text_list(&value["assignees"]),
        labels: text_list(&value["labels"]),
    }
}

fn reconciliation(value: &Value) -> Option<Reconciliation> {
    match value.as_str()? {
        "settled" => Some(Reconciliation::Settled),
        "pending" => Some(Reconciliation::Pending),
        other => panic!("unexpected reconciliation {other}"),
    }
}

fn left_strings(value: &Value) -> Option<Vec<Option<&str>>> {
    value
        .as_array()
        .map(|values| values.iter().map(Value::as_str).collect())
}

fn right_strings(value: &Value) -> Option<Vec<&str>> {
    value
        .as_array()
        .map(|values| values.iter().filter_map(Value::as_str).collect())
}

fn replay(name: &str, input: &Value) -> Value {
    match name {
        "listedPullRequestState" => {
            listed_pull_request_state(listed_pull_request(&input["pullRequest"])).to_json()
        }
        "reconcilablePullRequestNumber" => number_or_null(reconcilable_pull_request_number(
            &reconcile_item(&input["item"]),
            &repository(&input["repository"]),
        )),
        "reconcilableIssueNumber" => number_or_null(reconcilable_issue_number(
            &reconcile_item(&input["item"]),
            &repository(&input["repository"]),
        )),
        "attachedPullRequestNumber" => number_or_null(attached_pull_request_number(
            &attached_source(&input["source"]),
            &repository(&input["repository"]),
        )),
        "reconciledIssueClosedEvent" => reconciled_issue_closed_event(
            &repository(&input["repository"]),
            number(&input["issueNumber"]),
            &issue_state(&input["state"]),
        ),
        "reconciledIssueRelabeledEvent" => reconciled_issue_relabeled_event(
            &repository(&input["repository"]),
            number(&input["issueNumber"]),
            &issue_state(&input["state"]),
        ),
        "reconciledIssueOpenedEvent" => reconciled_issue_opened_event(
            &repository(&input["repository"]),
            number(&input["issueNumber"]),
            &issue_state(&input["state"]),
        ),
        "polledPullRequestEvent" => polled_pull_request_event(
            &repository(&input["repository"]),
            number(&input["pullRequestNumber"]),
            &pull_request_state(&input["state"]),
        ),
        "reconciledPullRequestOpenedEvent" => reconciled_pull_request_opened_event(
            &repository(&input["repository"]),
            number(&input["pullRequestNumber"]),
            &pull_request_state(&input["state"]),
        ),
        "reconciledClosedEvent" => reconciled_closed_event(
            &repository(&input["repository"]),
            number(&input["pullRequestNumber"]),
            &pull_request_state(&input["state"]),
            input["state"]["mergedBy"].as_str(),
        ),
        "pullRequestPayload" => pull_request_payload(
            number(&input["pullRequestNumber"]),
            &pull_request_state(&input["state"]),
        ),
        "reconciledPullRequestMetadata" => reconciled_pull_request_metadata(
            &pull_request_state(&input["state"]),
            reconciliation(&input["reconciliation"]),
            input["authorTrusted"].as_bool(),
        ),
        "reconciledPullRequestOutcome" => Value::from(
            reconciled_pull_request_outcome(
                input["metadata"]["state"].as_str(),
                input["metadata"]["merged"].as_bool(),
            )
            .map_or(Value::Null, Value::from),
        ),
        "sameStrings" => Value::Bool(same_strings(
            left_strings(&input["left"]).as_deref(),
            right_strings(&input["right"]).as_deref(),
        )),
        other => panic!("fixture names unknown function {other}"),
    }
}

#[test]
fn every_captured_row_matches_the_original_js() {
    let mut rows = 0;
    for (index, line) in FIXTURES.lines().enumerate() {
        let row: Value = serde_json::from_str(line).expect("fixture row is JSON");
        let name = row["fn"].as_str().expect("fixture row names a function");
        let actual = replay(name, &row["input"]);
        let expected = row.get("output").cloned().unwrap_or(Value::Null);
        assert_eq!(
            actual, expected,
            "row {index} ({name}) diverges from the JS output"
        );
        rows += 1;
    }
    assert_eq!(rows, 64, "fixture row count");
}
