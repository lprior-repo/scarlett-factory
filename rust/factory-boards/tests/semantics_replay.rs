//! Replay of captured semantics.js outputs (Node 20, @mastra/factory dist) against the Rust port.

#![allow(clippy::unwrap_used)]
#![allow(clippy::expect_used)]

use std::collections::HashMap;

use factory_board_engine::factory_contract::{has_pull_request, source_external_id};
use factory_boards::board::Board;
use factory_boards::decl::{BoardDecl, Flag, PhaseDecl, RunnerDecl};
use factory_boards::semantics::*;
use serde_json::json;

fn make_phase(
    phase_id: &str,
    kind: &str,
    runner_context: Option<&str>,
    tools: Vec<&str>,
    next_phases: Vec<&str>,
) -> PhaseDecl {
    make_phase_named(phase_id, phase_id, kind, runner_context, tools, next_phases)
}

fn make_phase_named(
    _phase_id: &str,
    name: &str,
    kind: &str,
    runner_context: Option<&str>,
    tools: Vec<&str>,
    next_phases: Vec<&str>,
) -> PhaseDecl {
    let auto_start = match kind {
        "working" => Some(Flag::Bool(false)),
        _ => None,
    };
    PhaseDecl {
        name: Some(name.to_string()),
        title: None,
        kind: kind.to_string(),
        next: None,
        next_phases: next_phases.into_iter().map(|p| p.to_string()).collect(),
        role: None,
        runner: runner_context.map(|c| RunnerDecl {
            context: Some(c.to_string()),
        }),
        auto_start,
        auto_start_when: false,
        exit_tool: None,
        tools: if tools.is_empty() {
            None
        } else {
            Some(tools.into_iter().map(|t| t.to_string()).collect())
        },
        outcomes: None,
        on_enter: false,
        on_exit: false,
    }
}

fn work_board() -> Board {
    // Board definition inferred from capture outputs
    let intake = make_phase_named(
        "intake",
        "Intake",
        "resting",
        None,
        vec![],
        vec!["planning", "pr-review", "done", "canceled"],
    );
    let planning = make_phase(
        "planning",
        "working",
        Some("work"),
        vec![],
        vec!["execute", "intake", "done", "canceled"],
    );
    let execute = make_phase(
        "execute",
        "working",
        Some("work"),
        vec![],
        vec!["pr-review", "done", "canceled"],
    );
    let pr_review = make_phase(
        "pr-review",
        "working",
        Some("review"),
        vec!["factory_review_source", "factory_record_review_verdict"],
        vec!["execute", "done", "canceled"],
    );
    let done = make_phase_named("done", "Done", "terminal", None, vec![], vec![]);
    let canceled = make_phase_named("canceled", "Canceled", "terminal", None, vec![], vec![]);

    let decl = BoardDecl {
        id: "work".to_string(),
        name: Some("Work".to_string()),
        title: None,
        transition_policy: None,
        initial_phase: "intake".to_string(),
        source_closed: Some(factory_boards::decl::SourceClosedDecl {
            completed: "done".to_string(),
            canceled: "canceled".to_string(),
        }),
        phases: vec![
            ("intake".to_string(), intake),
            ("planning".to_string(), planning),
            ("execute".to_string(), execute),
            ("pr-review".to_string(), pr_review),
            ("done".to_string(), done),
            ("canceled".to_string(), canceled),
        ],
    };
    Board::define(&decl).expect("work board definition")
}

fn triage_board() -> Board {
    let intake = make_phase("intake", "resting", None, vec![], vec!["triage"]);
    let triage = make_phase("triage", "working", Some("work"), vec![], vec!["build"]);
    let build = make_phase(
        "build",
        "working",
        Some("builder"),
        vec!["factory_record_review_verdict"],
        vec!["review"],
    );
    let review = make_phase(
        "review",
        "working",
        Some("review"),
        vec!["factory_review_source", "factory_record_review_verdict"],
        vec!["done"],
    );
    let done = make_phase("done", "terminal", None, vec![], vec![]);

    let decl = BoardDecl {
        id: "triage".to_string(),
        name: Some("Triage Board".to_string()),
        title: None,
        transition_policy: None,
        initial_phase: "intake".to_string(),
        source_closed: None,
        phases: vec![
            ("intake".to_string(), intake),
            ("triage".to_string(), triage),
            ("build".to_string(), build),
            ("review".to_string(), review),
            ("done".to_string(), done),
        ],
    };
    Board::define(&decl).expect("triage board definition")
}

fn boards_with_work() -> HashMap<String, Board> {
    let mut boards = HashMap::new();
    boards.insert("work".to_string(), work_board());
    boards
}

fn boards_with_work_and_triage() -> HashMap<String, Board> {
    let mut boards = boards_with_work();
    boards.insert("triage".to_string(), triage_board());
    boards
}

// boardForWorkItem
#[test]
fn test_board_for_work_item_custom() {
    assert_eq!(board_for_work_item(&json!({ "board": "custom" })), "custom");
}

#[test]
fn test_board_for_work_item_default() {
    assert_eq!(board_for_work_item(&json!({})), "work");
}

// intakeTarget
#[test]
fn test_intake_target_empty() {
    let boards: HashMap<String, Board> = HashMap::new();
    assert!(intake_target(&boards).is_none());
}

#[test]
fn test_intake_target_work() {
    let boards = boards_with_work();
    let target = intake_target(&boards).unwrap();
    assert_eq!(target["board"], "work");
    assert_eq!(target["initialPhase"], "intake");
}

#[test]
fn test_intake_target_work_and_triage() {
    // When both work and triage boards exist, work is preferred
    let boards = boards_with_work_and_triage();
    let target = intake_target(&boards).unwrap();
    assert_eq!(target["board"], "work");
    assert_eq!(target["initialPhase"], "intake");
}

// withIntakeTarget
#[test]
fn test_with_intake_target_empty() {
    let boards: HashMap<String, Board> = HashMap::new();
    let result = with_intake_target(&boards);
    assert_eq!(result, json!({}));
}

#[test]
fn test_with_intake_target_work() {
    let boards = boards_with_work();
    let result = with_intake_target(&boards);
    assert_eq!(result["intake"]["board"], "work");
    assert_eq!(result["intake"]["initialPhase"], "intake");
}

// boardFlow
#[test]
fn test_board_flow_work() {
    let boards = boards_with_work();
    let work = boards.get("work").unwrap();
    let flow = board_flow_for(Some(work)).unwrap();
    assert_eq!(flow.initial_phase, "intake");
    assert_eq!(flow.completed.as_ref().unwrap().phase, "done");
    assert_eq!(flow.completed.as_ref().unwrap().title, "Done");
    assert_eq!(flow.canceled.as_ref().unwrap().phase, "canceled");
    assert_eq!(flow.canceled.as_ref().unwrap().title, "Canceled");
    assert_eq!(flow.pull_request_review, Some("pr-review".to_string()));
    assert_eq!(flow.build, Some("execute".to_string()));
    assert_eq!(flow.build_role, Some("work".to_string()));
}

#[test]
fn test_board_flow_null() {
    let flow = board_flow_for(None);
    assert!(flow.is_none());
}

#[test]
fn test_board_flow_triage() {
    let boards = boards_with_work_and_triage();
    let triage = boards.get("triage").unwrap();
    let flow = board_flow_for(Some(triage)).unwrap();
    assert_eq!(flow.initial_phase, "intake");
    assert_eq!(flow.completed.as_ref().unwrap().phase, "done");
    assert_eq!(flow.triage.as_deref(), Some("triage"));
    assert_eq!(flow.pull_request_review.as_deref(), Some("review"));
    assert_eq!(flow.build.as_deref(), Some("build"));
    assert_eq!(flow.build_role.as_deref(), Some("builder"));
}

// cardBoardFlow
#[test]
fn test_card_board_flow_on_work() {
    let boards = boards_with_work();
    let item = json!({ "board": "work" });
    let flow = card_board_flow(&boards, &item);
    assert_eq!(flow["initialPhase"], "intake");
    assert_eq!(flow["completed"]["phase"], "done");
}

#[test]
fn test_card_board_flow_null_item() {
    let boards: HashMap<String, Board> = HashMap::new();
    let flow = card_board_flow(&boards, &json!(null));
    assert_eq!(flow, json!({}));
}

// awaitsAcceptance - resting phases return true
#[test]
fn test_awaits_acceptance_work_intake() {
    let boards = boards_with_work();
    let work = boards.get("work").unwrap();
    assert!(awaits_acceptance(Some(work), "intake"));
}

#[test]
fn test_awaits_acceptance_null_board() {
    assert!(!awaits_acceptance(None, "backlog"));
}

// isPullRequestReviewPhase
#[test]
fn test_is_pull_request_review_phase_in_progress() {
    let boards = boards_with_work();
    let work = boards.get("work").unwrap();
    assert!(!is_pull_request_review_phase(Some(work), "execute"));
}

#[test]
fn test_is_pull_request_review_phase_pr_review() {
    let boards = boards_with_work();
    let work = boards.get("work").unwrap();
    assert!(is_pull_request_review_phase(Some(work), "pr-review"));
}

// hasPullRequest
#[test]
fn test_has_pull_request_pr_card() {
    assert!(has_pull_request(&json!({ "source": "github-pr" })));
}

#[test]
fn test_has_pull_request_issue_card() {
    assert!(!has_pull_request(&json!({ "source": "github-issue" })));
}

#[test]
fn test_has_pull_request_issue_with_pr_source() {
    let item = json!({
        "source": null,
        "workItem": {
            "sources": [{ "sourceType": "pull-request", "provider": "github", "externalId": "123" }]
        }
    });
    assert!(has_pull_request(&item));
}

#[test]
fn test_has_pull_request_empty() {
    assert!(!has_pull_request(&json!({})));
}

// cardOwnsBranch
#[test]
fn test_card_owns_branch_match() {
    let card = json!({
        "id": "abc123def456",
        "externalSource": { "integrationId": "github", "type": "issue", "externalId": "issue:123" },
        "workItem": { "metadata": {} },
        "sessions": { "s1": { "branch": "factory/issue-123-abcdef123456" } }
    });
    assert!(card_owns_branch(
        &card,
        Some("factory/issue-123-abcdef123456")
    ));
}

#[test]
fn test_card_owns_branch_no_match() {
    let card = json!({
        "id": "abc123def456",
        "externalSource": { "integrationId": "github", "type": "issue", "externalId": "issue:123" },
        "workItem": { "metadata": {} },
        "sessions": { "s1": { "branch": "factory/issue-123-abcdef123456" } }
    });
    assert!(!card_owns_branch(
        &card,
        Some("factory/issue-123-abcdef123457")
    ));
}

#[test]
fn test_card_owns_branch_none() {
    let card = json!({
        "id": "abc123def456",
        "externalSource": { "integrationId": "github", "type": "issue", "externalId": "issue:123" },
        "workItem": { "metadata": {} },
        "sessions": { "s1": { "branch": "factory/issue-123-abcdef123456" } }
    });
    assert!(!card_owns_branch(&card, None));
}

// reviewedChangeRequest
#[test]
fn test_reviewed_change_request_pr_item() {
    let item = json!({
        "id": "pr-item-1-abc123def456",
        "source": "github-pr",
        "workItem": { "metadata": { "githubPullRequestNumber": 456, "headBranch": "feature-branch" } },
        "metadata": { "githubPullRequestNumber": 456, "headBranch": "feature-branch" }
    });
    let result = reviewed_change_request(&item).unwrap();
    assert_eq!(result["provider"], "github");
    assert_eq!(result["number"].as_f64().unwrap(), 456.0);
    assert_eq!(result["url"], json!(null));
    assert_eq!(result["headBranch"], "feature-branch");
    assert_eq!(result["standalone"], true);
}

#[test]
fn test_reviewed_change_request_issue_item() {
    let item = json!({
        "id": "issue-1-abc123def456",
        "source": "github-issue",
        "workItem": {
            "metadata": { "githubIssueNumber": 789 },
            "sources": [{ "sourceType": "pull-request", "provider": "github", "externalId": "pr:555", "metadata": { "githubPullRequestNumber": 555, "headBranch": "pr-branch" } }]
        },
        "metadata": { "githubIssueNumber": 789 },
        "sessions": { "s1": { "branch": "factory/issue-789-abcdef123456" } }
    });
    let result = reviewed_change_request(&item).unwrap();
    assert_eq!(result["provider"], "github");
    assert_eq!(result["number"].as_f64().unwrap(), 555.0);
    assert_eq!(result["headBranch"], "pr-branch");
    assert_eq!(result["standalone"], false);
}

// hasRecordedVerdict
#[test]
fn test_has_recorded_verdict_with_verdict() {
    let item = json!({ "metadata": { "reviewVerdict": "approved" } });
    assert!(has_recorded_verdict(&item));
}

#[test]
fn test_has_recorded_verdict_no_verdict() {
    let item = json!({});
    assert!(!has_recorded_verdict(&item));
}

// reviewsPullRequest
#[test]
fn test_reviews_pull_request_has_flow_and_pr() {
    let context = json!({
        "flow": { "pullRequestReview": "review" },
        "item": { "source": "github-pr" }
    });
    assert!(reviews_pull_request(&context));
}

#[test]
fn test_reviews_pull_request_has_flow_no_pr() {
    let context = json!({
        "flow": { "pullRequestReview": "review" },
        "item": {}
    });
    assert!(!reviews_pull_request(&context));
}

#[test]
fn test_reviews_pull_request_no_flow_has_pr() {
    let context = json!({
        "flow": {},
        "item": { "source": "github-pr" }
    });
    assert!(!reviews_pull_request(&context));
}

#[test]
fn test_reviews_pull_request_empty() {
    let context = json!({});
    assert!(!reviews_pull_request(&context));
}

// eventBoardId
#[test]
fn test_event_board_id_item_and_board() {
    let context = json!({ "item": { "id": "1" }, "board": "work", "pullRequestIntake": false });
    assert_eq!(event_board_id(&context), Some("work".to_string()));
}

#[test]
fn test_event_board_id_pull_request_intake() {
    let context = json!({ "item": { "id": "1" }, "board": "work", "pullRequestIntake": true });
    assert!(event_board_id(&context).is_none());
}

#[test]
fn test_event_board_id_no_item() {
    let context = json!({ "item": null, "board": "work" });
    assert!(event_board_id(&context).is_none());
}

#[test]
fn test_event_board_id_empty() {
    let context = json!({});
    assert!(event_board_id(&context).is_none());
}

// isTerminalWorkItem
#[test]
fn test_is_terminal_work_item_done() {
    let boards = boards_with_work();
    let item = json!({ "board": "work", "stages": ["done"] });
    assert!(is_terminal_work_item(&boards, &item));
}

#[test]
fn test_is_terminal_work_item_intake() {
    let boards = boards_with_work();
    let item = json!({ "board": "work", "stages": ["intake"] });
    assert!(!is_terminal_work_item(&boards, &item));
}

#[test]
fn test_is_terminal_work_item_missing_board() {
    let boards = boards_with_work();
    let item = json!({ "board": "missing", "stages": ["done"] });
    assert!(!is_terminal_work_item(&boards, &item));
}

// boardPhaseOutcomes
#[test]
fn test_board_phase_outcomes_intake() {
    let boards = boards_with_work();
    let outcomes = board_phase_outcomes(&boards);
    let item = json!({ "board": "work" });
    assert_eq!(outcomes(&item, "intake"), "queued");
}

#[test]
fn test_board_phase_outcomes_execute() {
    let boards = boards_with_work();
    let outcomes = board_phase_outcomes(&boards);
    let item = json!({ "board": "work" });
    assert_eq!(outcomes(&item, "execute"), "pipeline");
}

#[test]
fn test_board_phase_outcomes_done() {
    let boards = boards_with_work();
    let outcomes = board_phase_outcomes(&boards);
    let item = json!({ "board": "work" });
    assert_eq!(outcomes(&item, "done"), "completed");
}

#[test]
fn test_board_phase_outcomes_missing() {
    let boards = boards_with_work();
    let outcomes = board_phase_outcomes(&boards);
    let item = json!({ "board": "work" });
    assert_eq!(outcomes(&item, "missing"), "pipeline");
}

// resolveBoardClosure
#[test]
fn test_resolve_board_closure_intake() {
    let boards = boards_with_work();
    let item = json!({ "board": "work", "stages": ["intake"] });
    let result = resolve_board_closure(&boards, &item).unwrap();
    assert_eq!(result["boardTitle"], "Work");
    assert_eq!(result["completed"]["phase"], "done");
    assert_eq!(result["completed"]["title"], "Done");
    assert_eq!(result["canceled"]["phase"], "canceled");
    assert_eq!(result["canceled"]["title"], "Canceled");
    assert_eq!(result["itemTerminal"], false);
}

#[test]
fn test_resolve_board_closure_done() {
    let boards = boards_with_work();
    let item = json!({ "board": "work", "stages": ["done"] });
    let result = resolve_board_closure(&boards, &item).unwrap();
    assert_eq!(result["itemTerminal"], true);
}

#[test]
fn test_resolve_board_closure_missing_board() {
    let boards = boards_with_work();
    let item = json!({ "board": "missing", "stages": ["intake"] });
    let result = resolve_board_closure(&boards, &item);
    assert!(result.is_none());
}

// withBoardClosure
#[test]
fn test_with_board_closure_intake() {
    let boards = boards_with_work();
    let item = json!({ "board": "work", "stages": ["intake"] });
    let result = with_board_closure(&boards, &item);
    assert_eq!(result["boardClosure"]["boardTitle"], "Work");
    assert_eq!(result["boardClosure"]["itemTerminal"], false);
}

#[test]
fn test_with_board_closure_missing_board() {
    let boards = boards_with_work();
    let item = json!({ "board": "missing", "stages": ["intake"] });
    let result = with_board_closure(&boards, &item);
    assert_eq!(result, json!({}));
}

// rulePhaseField
#[test]
fn test_rule_phase_field_intake() {
    let boards = boards_with_work();
    let item = json!({ "board": "work", "stages": ["intake"] });
    let result = rule_phase_field(&boards, &item);
    // intake is a resting phase with no runner context, so only kind and nextPhases
    assert_eq!(result["phase"]["kind"], "resting");
    assert_eq!(
        result["phase"]["nextPhases"],
        json!(["planning", "pr-review", "done", "canceled"])
    );
}

#[test]
fn test_rule_phase_field_execute() {
    let boards = boards_with_work();
    let item = json!({ "board": "work", "stages": ["execute"] });
    let result = rule_phase_field(&boards, &item);
    assert_eq!(result["phase"]["kind"], "working");
}

// sourceExternalId
#[test]
fn test_source_external_id_pr() {
    let source = json!({
        "sourceType": "pull-request",
        "workspaceId": null,
        "externalId": "pull-request:123"
    });
    assert_eq!(source_external_id(&source), "123");
}

#[test]
fn test_source_external_id_issue_with_workspace() {
    let source = json!({
        "sourceType": "issue",
        "workspaceId": "ws1",
        "externalId": "issue:ws1:456"
    });
    assert_eq!(source_external_id(&source), "456");
}

#[test]
fn test_source_external_id_issue_no_workspace() {
    let source = json!({
        "sourceType": "issue",
        "workspaceId": null,
        "externalId": "issue:789"
    });
    assert_eq!(source_external_id(&source), "789");
}

#[test]
fn test_source_external_id_no_prefix() {
    let source = json!({
        "sourceType": "issue",
        "workspaceId": null,
        "externalId": "no-prefix"
    });
    assert_eq!(source_external_id(&source), "no-prefix");
}
