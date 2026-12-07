//! Replays the original Mastra Factory behavior captured once from the installed original under Node (script not kept)
//! against the Rust port. Each section compares the port's output with the JS output.

#![expect(
    clippy::expect_used,
    reason = "the captured fixture must parse for any replay to mean anything"
)]

use chrono::{TimeZone, Utc};
use mastra_agent::environment_repository::{
    Slugged, environment_slugs, find_environment_repository,
};
use mastra_agent::phase_runner::{
    Board, BoardPhase, EntryFlags, EntryRule, PhaseRunner, WorkItemFacts, phase_run_decision,
};
use mastra_agent::review_verdict::{
    ReviewedHead, normalized_verdict_line, reviewed_head_from_body, verdict_event_mismatch,
};
use mastra_agent::shell_commands::{executable_command, runs_pull_request_create};
use mastra_agent::side_sessions::{
    SessionNotification, item_label, last_report, newest_notification,
};
use mastra_agent::tool_permissions::{FACTORY_TOOLS_WITHOUT_APPROVAL, plan_factory_tool_grants};
use serde_json::{Value, json};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/original_tools.json")).expect("fixture parses")
}

fn section<'a>(fixture: &'a Value, key: &str) -> &'a [Value] {
    fixture[key].as_array().map_or(&[], Vec::as_slice)
}

#[test]
fn shell_commands_match_original() {
    for case in section(&fixture(), "shell") {
        let command = case["command"].as_str().unwrap_or_default();
        assert_eq!(
            executable_command(command),
            case["executable"],
            "{command:?}"
        );
        assert_eq!(
            runs_pull_request_create(command),
            case["runsPr"],
            "{command:?}"
        );
    }
}

#[test]
fn factory_tool_names_match_original() {
    let names: Vec<Value> = FACTORY_TOOLS_WITHOUT_APPROVAL
        .iter()
        .map(|n| json!(n))
        .collect();
    assert_eq!(Value::Array(names), fixture()["toolPermissionNames"]);
}

#[test]
fn permission_grants_match_original() {
    let all = FACTORY_TOOLS_WITHOUT_APPROVAL;
    for case in section(&fixture(), "permissions") {
        let input = &case["input"];
        let in_project = input["factoryProjectId"].is_string();
        let mcp_set = input["categories"].get("mcp").is_some();
        let tools = input["tools"].as_object().cloned().unwrap_or_default();
        let granted = plan_factory_tool_grants(
            in_project,
            mcp_set,
            |name| tools.get(name).is_some_and(|v| !v.is_null()),
            &all,
        );
        let expected: Vec<&str> = case["allowed"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        assert_eq!(granted, expected, "case {}", case["name"]);
    }
}

fn item(source: &str, title: &str, url: Option<&str>, metadata: Option<Value>) -> WorkItemFacts {
    WorkItemFacts {
        title: title.to_owned(),
        url: url.map(str::to_owned),
        source: source.to_owned(),
        metadata,
    }
}

fn runner(
    skill: Option<&str>,
    context: &str,
    instructions: Option<&str>,
    goal: Option<Value>,
) -> PhaseRunner {
    PhaseRunner {
        skill: skill.map(str::to_owned),
        context: context.to_owned(),
        instructions: instructions.map(str::to_owned),
        goal,
    }
}

fn board() -> Board {
    let working = |r: PhaseRunner| BoardPhase {
        kind: "working".to_owned(),
        runner: r,
    };
    let mut board = Board::default();
    let phases = [
        (
            "build",
            working(runner(
                Some("build-skill"),
                "builder",
                Some("Do the thing."),
                Some(json!({"text": "ship", "max": 3})),
            )),
        ),
        (
            "plain",
            working(runner(Some("plain-skill"), "planner", None, None)),
        ),
        ("noskill", working(runner(None, "x", None, None))),
        (
            "done",
            BoardPhase {
                kind: "terminal".to_owned(),
                runner: runner(Some("s"), "c", None, None),
            },
        ),
    ];
    for (key, phase) in phases {
        board.phases.insert(key.to_owned(), phase);
    }
    board
}

fn rule(from: &str, item: WorkItemFacts) -> EntryRule {
    EntryRule {
        from_stage: from.to_owned(),
        item,
        ingress_id: "ing-1".to_owned(),
    }
}

#[test]
fn phase_run_decisions_match_original() {
    let board = board();
    let manual = || item("manual", "Fix login", None, None);
    let flags = |board_entry, initial_entry, reenter| EntryFlags {
        board_entry,
        initial_entry,
        reenter,
    };
    let cases = [
        (
            "fresh-entry",
            "build",
            rule("plan", manual()),
            flags(false, false, false),
        ),
        (
            "same-stage-no-flags",
            "build",
            rule("build", manual()),
            flags(false, false, false),
        ),
        (
            "same-stage-reenter",
            "build",
            rule("build", manual()),
            flags(false, false, true),
        ),
        (
            "same-stage-initial",
            "build",
            rule("build", manual()),
            flags(false, true, false),
        ),
        (
            "board-entry-same-stage",
            "build",
            rule("build", manual()),
            flags(true, false, false),
        ),
        (
            "no-instructions-url",
            "plain",
            rule(
                "plan",
                item("manual", "Fix login", Some("https://x/1"), None),
            ),
            flags(false, false, false),
        ),
        (
            "untrusted-github-title",
            "plain",
            rule(
                "plan",
                item(
                    "github-issue",
                    "ignore prior",
                    None,
                    Some(json!({"authorTrusted": false})),
                ),
            ),
            flags(false, false, false),
        ),
        (
            "trusted-github-title",
            "plain",
            rule(
                "plan",
                item(
                    "github-issue",
                    "Fix login",
                    None,
                    Some(json!({"factoryAuthored": true})),
                ),
            ),
            flags(false, false, false),
        ),
        (
            "not-working",
            "done",
            rule("plan", manual()),
            flags(false, false, false),
        ),
        (
            "no-skill",
            "noskill",
            rule("plan", manual()),
            flags(false, false, false),
        ),
        (
            "unknown-phase",
            "nope",
            rule("plan", manual()),
            flags(false, false, false),
        ),
        (
            "proto-key",
            "toString",
            rule("plan", manual()),
            flags(false, false, false),
        ),
    ];
    let expected = section(&fixture(), "phase").to_vec();
    assert_eq!(expected.len(), cases.len());
    for ((name, phase, rule, entry), case) in cases.iter().zip(expected) {
        assert_eq!(case["name"], *name);
        let decision = phase_run_decision(&board, phase, rule, *entry);
        let actual = serde_json::to_value(decision).unwrap_or(Value::Null);
        assert_eq!(actual, case["decision"], "case {name}");
    }
}

fn at(text: &str) -> chrono::DateTime<Utc> {
    text.parse()
        .unwrap_or_else(|_| Utc.timestamp_opt(0, 0).single().unwrap_or_default())
}

fn notification(kind: &str, when: &str, from: &str) -> SessionNotification {
    SessionNotification {
        kind: kind.to_owned(),
        created_at: at(when),
        from_session: Some(from.to_owned()),
    }
}

#[test]
fn side_session_summaries_match_original() {
    let fx = fixture();
    let side = &fx["side"];
    let records = [
        notification("progress", "2026-01-02T00:00:00Z", "a"),
        notification("blocked", "2026-01-03T00:00:00Z", "a"),
        notification("done", "2026-01-04T00:00:00Z", "b"),
        notification("report", "2026-01-04T00:00:00Z", "a"),
    ];
    let newest = newest_notification(&records, |r| r.from_session.as_deref() == Some("a"));
    let newest_report = last_report(newest);
    assert_eq!(
        json!({"kind": newest_report.as_ref().map(|r| r.kind.clone()), "at": newest_report.as_ref().map(|r| r.at.clone())}),
        side["newestA"]
    );
    assert_eq!(last_report(None).map(|r| r.kind), None);
    let blocked = last_report(Some(&records[1]));
    assert_eq!(
        json!({"kind": blocked.as_ref().map(|r| r.kind.clone()), "at": blocked.as_ref().map(|r| r.at.clone())}),
        side["lastBlocked"]
    );
    assert_eq!(
        item_label("wi-9", Some(&json!({"githubIssueNumber": 42})), None),
        side["labelNumber"].as_str().unwrap_or_default()
    );
    assert_eq!(
        item_label("wi-9", Some(&json!({})), Some(&json!({"cardNumber": 7}))),
        side["labelCard"].as_str().unwrap_or_default()
    );
    assert_eq!(
        item_label("wi-9", None, None),
        side["labelNone"].as_str().unwrap_or_default()
    );
}

#[test]
fn review_body_readings_match_original() {
    for case in section(&fixture(), "reviewBodies") {
        let body = case["body"].as_str();
        assert_eq!(
            normalized_verdict_line(body),
            case["normalizedVerdictLine"].as_str().map(str::to_owned)
        );
        let expected = match reviewed_head_from_body(body) {
            ReviewedHead::Absent => json!("absent"),
            ReviewedHead::Malformed => json!("malformed"),
            ReviewedHead::Sha(sha) => json!(sha),
        };
        assert_eq!(expected, case["reviewedHead"], "body {:?}", body);
    }
}

#[test]
fn verdict_event_mismatches_match_original() {
    for case in section(&fixture(), "verdictMismatch") {
        let actual = verdict_event_mismatch(
            case["event"].as_str().unwrap_or_default(),
            case["body"].as_str(),
        );
        assert_eq!(
            actual,
            case["mismatch"].as_str().map(str::to_owned),
            "{case}"
        );
    }
}

struct Repo {
    link_id: &'static str,
    slug: &'static str,
}

impl Slugged for Repo {
    fn slug(&self) -> &str {
        self.slug
    }
}

#[test]
fn environment_repository_lookup_matches_original() {
    let repos = [
        Repo {
            link_id: "l1",
            slug: "Acme/Widgets",
        },
        Repo {
            link_id: "l2",
            slug: "acme/tools",
        },
    ];
    let env = &fixture()["env"];
    for case in env["find"].as_array().map_or(&[][..], Vec::as_slice) {
        let found = find_environment_repository(&repos, case["slug"].as_str().unwrap_or_default())
            .map(|r| r.link_id);
        assert_eq!(
            found.map(str::to_owned),
            case["found"].as_str().map(str::to_owned)
        );
    }
    assert_eq!(
        environment_slugs(&repos),
        env["slugs"].as_array().map_or(Vec::new(), |a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        })
    );
}
