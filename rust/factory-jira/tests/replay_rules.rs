//! Replays `fixtures/rules.json` (captured from the installed `integrations/jira/default-rules.js`,
//! `rules.js` `boardEventFor` and `reconciliation-config.js`) against the Rust ports.

use factory_jira::agent_tools::tool_error;
use factory_jira::default_rules::{
    BoardClosure, BoardEvent, ClosedContext, ClosureTarget, IntakeTarget, ObservedContext,
    RuleEvent, board_event_for, issue_closed, issue_observed,
};
use factory_jira::error::{JiraApiError, JiraError};
use factory_jira::issue_ingress::IngressIssue;
use factory_jira::reconciliation_config::{
    jira_reconciliation_interval, optional_positive_integer,
};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/rules.json")).unwrap_or_default()
}

fn case(group: &str, name: &str) -> Value {
    fixture()[group]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["name"] == name)
        .map(|c| c["out"].clone())
        .unwrap_or_default()
}

const INGRESS_ID: &str = "jira:10001:2026-01-02T00:00:00.000Z";

fn issue(state_type: &str, assignee: Option<&str>, labels: &[&str]) -> IngressIssue {
    IngressIssue {
        id: "10001".to_owned(),
        identifier: "ENG-1".to_owned(),
        title: "Fix login".to_owned(),
        url: "https://x.atlassian.net/browse/ENG-1".to_owned(),
        state: if state_type == "completed" {
            "Done".to_owned()
        } else if state_type == "canceled" {
            "Canceled".to_owned()
        } else {
            "In Progress".to_owned()
        },
        state_type: state_type.to_owned(),
        priority_label: "High".to_owned(),
        assignee: assignee.map(str::to_owned),
        author: Some("bob".to_owned()),
        project: Some("ENG".to_owned()),
        site: Some("x.atlassian.net".to_owned()),
        labels: labels.iter().map(|l| (*l).to_owned()).collect(),
        created_at: "2026-01-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-01-02T00:00:00.000Z".to_owned(),
    }
}

fn intake() -> IntakeTarget {
    IntakeTarget {
        board: json!("board-1"),
        initial_phase: "todo".to_owned(),
    }
}

fn closure() -> BoardClosure {
    BoardClosure {
        board_title: "Eng board".to_owned(),
        item_terminal: false,
        completed: ClosureTarget {
            phase: "done".to_owned(),
            title: "Done".to_owned(),
        },
        canceled: ClosureTarget {
            phase: "dropped".to_owned(),
            title: "Dropped".to_owned(),
        },
    }
}

#[test]
fn observed_matches_js_capture() {
    let target = intake();
    let open = issue("started", Some("ada"), &["bug", "p1"]);
    let unassigned = issue("started", None, &[]);

    let new_with_intake = ObservedContext {
        ingress_id: INGRESS_ID,
        issue: &open,
        item_present: false,
        intake: Some(&target),
    };
    assert_eq!(
        issue_observed(&new_with_intake),
        Some(case("observed", "new_issue_with_intake"))
    );

    let no_assignee = ObservedContext {
        ingress_id: INGRESS_ID,
        issue: &unassigned,
        item_present: false,
        intake: Some(&target),
    };
    assert_eq!(
        issue_observed(&no_assignee),
        Some(case("observed", "new_issue_no_assignee"))
    );

    let existing = ObservedContext {
        ingress_id: INGRESS_ID,
        issue: &open,
        item_present: true,
        intake: Some(&target),
    };
    assert_eq!(
        issue_observed(&existing),
        None,
        "an existing item gets no triage decision"
    );
    assert!(case("observed", "existing_item_no_triage").is_null());

    let no_target = ObservedContext {
        ingress_id: INGRESS_ID,
        issue: &open,
        item_present: false,
        intake: None,
    };
    assert_eq!(issue_observed(&no_target), None);
    assert!(case("observed", "no_intake_target").is_null());
}

#[test]
fn closed_matches_js_capture() {
    let board = json!({ "id": "board-1", "title": "Eng" });
    let plan = closure();
    let terminal = BoardClosure {
        item_terminal: true,
        ..closure()
    };

    let completed = issue("completed", Some("ada"), &["bug", "p1"]);
    let canceled = issue("canceled", Some("ada"), &["bug", "p1"]);
    let open = issue("started", Some("ada"), &["bug", "p1"]);

    let cases: [(&str, ClosedContext<'_>); 7] = [
        (
            "completed_closes_done",
            ClosedContext {
                ingress_id: INGRESS_ID,
                issue: &completed,
                item_source: Some("jira-issue"),
                board: Some(&board),
                closure: Some(&plan),
            },
        ),
        (
            "canceled_closes_dropped",
            ClosedContext {
                ingress_id: INGRESS_ID,
                issue: &canceled,
                item_source: Some("jira-issue"),
                board: Some(&board),
                closure: Some(&plan),
            },
        ),
        (
            "open_issue_no_close",
            ClosedContext {
                ingress_id: INGRESS_ID,
                issue: &open,
                item_source: Some("jira-issue"),
                board: Some(&board),
                closure: Some(&plan),
            },
        ),
        (
            "item_terminal_no_close",
            ClosedContext {
                ingress_id: INGRESS_ID,
                issue: &completed,
                item_source: Some("jira-issue"),
                board: Some(&board),
                closure: Some(&terminal),
            },
        ),
        (
            "non_jira_item_no_close",
            ClosedContext {
                ingress_id: INGRESS_ID,
                issue: &completed,
                item_source: Some("github-pr"),
                board: Some(&board),
                closure: Some(&plan),
            },
        ),
        (
            "no_board_no_close",
            ClosedContext {
                ingress_id: INGRESS_ID,
                issue: &completed,
                item_source: Some("jira-issue"),
                board: None,
                closure: Some(&plan),
            },
        ),
        (
            "no_item_no_close",
            ClosedContext {
                ingress_id: INGRESS_ID,
                issue: &completed,
                item_source: None,
                board: Some(&board),
                closure: Some(&plan),
            },
        ),
    ];
    for (name, ctx) in cases {
        let expected = case("closed", name);
        let actual = issue_closed(&ctx).unwrap_or(Value::Null);
        assert_eq!(actual, expected, "closed case {name}");
    }
}

#[test]
fn board_events_match_js_capture() {
    let cases = [
        ("closed_canceled", RuleEvent::IssueClosed, "canceled", true),
        (
            "closed_completed_new",
            RuleEvent::IssueClosed,
            "completed",
            false,
        ),
        (
            "observed_new_item",
            RuleEvent::IssueObserved,
            "started",
            false,
        ),
        (
            "observed_existing_item",
            RuleEvent::IssueObserved,
            "started",
            true,
        ),
    ];
    for (name, event, state_type, item_present) in cases {
        let actual = board_event_for(event, state_type, item_present)
            .map_or(Value::Null, BoardEvent::to_value);
        assert_eq!(actual, case("events", name), "board event case {name}");
    }
}

#[test]
fn reconciliation_interval_matches_js_capture() {
    let entries = fixture()["intervals"].clone();
    for entry in entries.as_array().into_iter().flatten() {
        let input = entry["input"].as_str().unwrap_or_default();
        let reading = jira_reconciliation_interval(Some(input));
        let expected = entry["out"].as_u64();
        assert_eq!(reading.interval_ms, expected, "interval for {input:?}");
        assert_eq!(
            reading.warning.is_some(),
            entry["warned"].as_bool().unwrap_or(false),
            "warning for {input:?}"
        );
    }
    assert_eq!(jira_reconciliation_interval(None).interval_ms, None);
    assert!(fixture()["unset"].is_null());
}

#[test]
fn zero_warning_quotes_raw_value_as_js_does() {
    let reading = jira_reconciliation_interval(Some("0"));
    assert_eq!(
        reading.warning.as_deref(),
        Some(
            "[Jira reconciliation] MASTRACODE_JIRA_RECONCILE_INTERVAL_MS must be a positive integer; received \"0\"."
        )
    );
    assert_eq!(optional_positive_integer(Some("9007199254740993")), None);
}

#[test]
fn rejected_credentials_get_operator_message() {
    let auth = JiraError::Api(JiraApiError {
        message: "Jira API request failed (401)".to_owned(),
        status: 401,
        code: "jira_auth_failed",
    });
    assert_eq!(
        tool_error("Failed to fetch Jira issue", &auth),
        json!({ "error": "Jira rejected the configured credentials. Ask the operator to check the Jira API token." })
    );

    let server = JiraError::Api(JiraApiError {
        message: "Jira API request failed (500)".to_owned(),
        status: 500,
        code: "jira_request_failed",
    });
    assert_eq!(
        tool_error("Failed to post Jira comment", &server),
        json!({ "error": "Failed to post Jira comment: Jira API request failed (500)" })
    );
}
