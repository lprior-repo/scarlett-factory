use super::{CheckInput, Checkout, Violation, check, check_checkouts, check_run};
use crate::error::ParityError;
use crate::exclusions::Exclusions;
use crate::extract::{Extracted, Extraction, SourceSet};
use crate::manifest::Manifest;
use crate::results::{Outcome, RunResults, render};
use crate::row::{Row, Status};
use crate::source::{SOURCES, Source};
use crate::tests_index::TestInventory;
use std::path::Path;

fn row(key: &str, status: Status, tests: &[&str], notes: &str) -> Row {
    let mut row = Row::pending(&Extracted {
        source: Source::FabroApi,
        key: key.into(),
        area: "a".into(),
        location: "l".into(),
        title: "t".into(),
    });
    row.status = status;
    row.tests = tests.iter().map(|t| t.to_string()).collect();
    row.notes = notes.to_string();
    row
}

fn manifest(count: usize) -> Manifest {
    let mut manifest = Manifest {
        design_sha256: "sum".into(),
        ..Manifest::default()
    };
    for source in SOURCES {
        manifest
            .counts
            .insert(source, if source == Source::FabroApi { count } else { 0 });
    }
    manifest
}

fn inventory() -> TestInventory {
    let mut inventory = TestInventory::default();
    inventory.add("scarlett-flow", "does_it");
    inventory
}

fn results(name: &str, outcome: Outcome) -> Result<RunResults, ParityError> {
    let mut results = RunResults::default();
    results.add(
        Path::new("run.jsonl"),
        &render("head", &[(name.to_string(), outcome)]),
    )?;
    Ok(results)
}

fn run(
    rows: &[Row],
    count: usize,
    live: Vec<SourceSet>,
    results: Option<&RunResults>,
) -> Vec<String> {
    let text = "ruling U-3 user 2027-01-01 out of scope\nexclude U-3 fabro-api:GET /\n";
    let exclusions = Exclusions::parse(Path::new("x"), text).unwrap_or_default();
    let none = RunResults::default();
    let input = CheckInput {
        rows,
        manifest: &manifest(count),
        live: &Extraction {
            rows: live,
            witnesses: Vec::new(),
        },
        design_sha256: "sum",
        inventory: &inventory(),
        results: results.map_or(&none, |found| found),
        exclusions: &exclusions,
    };
    check(&input)
        .into_iter()
        .map(|Violation { kind, id, .. }| format!("{kind} {id}"))
        .collect()
}

fn live(keys: &[&str]) -> Vec<SourceSet> {
    let rows = keys
        .iter()
        .map(|key| Extracted {
            source: Source::FabroApi,
            key: key.to_string(),
            area: "a".into(),
            location: "l".into(),
            title: "t".into(),
        })
        .collect();
    vec![SourceSet {
        source: Source::FabroApi,
        rows,
    }]
}

const GOOD: &str = "scarlett-flow::scarlett_flow$m::does_it";

#[test]
fn fully_covered_row_passes() -> Result<(), ParityError> {
    let rows = [row("GET /", Status::Covered, &[GOOD], "")];
    let passed = results(GOOD, Outcome::Passed)?;
    assert_eq!(
        run(&rows, 1, live(&["GET /"]), Some(&passed)),
        Vec::<String>::new()
    );
    Ok(())
}

#[test]
fn pending_row_fails() {
    let rows = [row("GET /", Status::Pending, &[], "")];
    assert_eq!(
        run(&rows, 1, Vec::new(), None),
        vec!["pending fabro-api:GET /"]
    );
}

#[test]
fn missing_test_fails() {
    let rows = [row(
        "GET /",
        Status::Covered,
        &["scarlett-flow::scarlett_flow$m::absent"],
        "",
    )];
    assert_eq!(
        run(&rows, 1, Vec::new(), None),
        vec!["unknown-test fabro-api:GET /"]
    );
}

#[test]
fn covered_without_any_test_fails() {
    let rows = [row("GET /", Status::Covered, &[], "")];
    assert_eq!(
        run(&rows, 1, Vec::new(), None),
        vec!["covered-without-test fabro-api:GET /"]
    );
}

#[test]
fn proposed_exclusion_fails_but_approved_with_reason_passes() {
    let proposed = [row("GET /", Status::ProposedExclusion, &[], "why")];
    assert_eq!(
        run(&proposed, 1, Vec::new(), None),
        vec!["unapproved-exclusion fabro-api:GET /"]
    );
    let approved = [row(
        "GET /",
        Status::ApprovedExclusion,
        &[],
        "U-3 out of scope",
    )];
    assert_eq!(run(&approved, 1, Vec::new(), None), Vec::<String>::new());
    let bare = [row("GET /", Status::ApprovedExclusion, &[], "")];
    assert_eq!(
        run(&bare, 1, Vec::new(), None),
        vec!["exclusion-without-reason fabro-api:GET /"]
    );
}

#[test]
fn removed_upstream_row_fails() {
    let rows = [
        row("GET /", Status::ApprovedExclusion, &[], "U-3"),
        row("GET /gone", Status::ApprovedExclusion, &[], "U-3"),
    ];
    assert_eq!(
        run(&rows, 2, live(&["GET /"]), None),
        vec![
            "count-mismatch fabro-api",
            "removed-upstream fabro-api:GET /gone",
            "unapproved-exclusion fabro-api:GET /gone"
        ]
    );
}

#[test]
fn upstream_row_absent_from_ledger_fails() {
    let rows = [row("GET /", Status::ApprovedExclusion, &[], "U-3")];
    assert_eq!(
        run(&rows, 1, live(&["GET /", "GET /new"]), None),
        vec!["count-mismatch fabro-api", "missing-row fabro-api:GET /new"]
    );
}

#[test]
fn duplicate_id_fails() {
    let rows = [
        row("GET /", Status::ApprovedExclusion, &[], "U-3"),
        row("GET /", Status::ApprovedExclusion, &[], "U-3"),
    ];
    assert_eq!(
        run(&rows, 2, Vec::new(), None),
        vec!["duplicate-id fabro-api:GET /"]
    );
}

#[test]
fn wrong_count_fails() {
    let rows = [row("GET /", Status::ApprovedExclusion, &[], "U-3")];
    assert_eq!(
        run(&rows, 5, Vec::new(), None),
        vec!["count-mismatch fabro-api"]
    );
}

#[test]
fn existing_test_that_did_not_pass_fails() -> Result<(), ParityError> {
    let rows = [row("GET /", Status::Covered, &[GOOD], "")];
    let kind = |results: &RunResults| run(&rows, 1, Vec::new(), Some(results));
    assert_eq!(
        kind(&results("scarlett-flow::other$t", Outcome::Passed)?),
        vec!["test-not-run fabro-api:GET /"]
    );
    assert_eq!(
        kind(&results(GOOD, Outcome::Failed)?),
        vec!["failed-test fabro-api:GET /"]
    );
    assert_eq!(
        kind(&results(GOOD, Outcome::Ignored)?),
        vec!["ignored-test fabro-api:GET /"]
    );
    Ok(())
}

#[test]
fn exclusion_under_another_ruling_or_row_fails() {
    let wrong_ruling = [row("GET /", Status::ApprovedExclusion, &[], "U-30")];
    assert_eq!(
        run(&wrong_ruling, 1, Vec::new(), None),
        vec!["unapproved-exclusion fabro-api:GET /"]
    );
    let wrong_row = [
        row("GET /", Status::ApprovedExclusion, &[], "U-3"),
        row("GET /b", Status::ApprovedExclusion, &[], "U-3"),
    ];
    assert_eq!(
        run(&wrong_row, 2, Vec::new(), None),
        vec!["unapproved-exclusion fabro-api:GET /b"]
    );
}

#[test]
fn results_from_another_commit_or_a_dirty_tree_fail() -> Result<(), ParityError> {
    let results = results(GOOD, Outcome::Passed)?;
    let kinds = |head, clean| {
        check_run(&results, head, clean)
            .into_iter()
            .map(|found| found.kind)
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds("head", true), Vec::<&str>::new());
    assert_eq!(kinds("later", true), vec!["stale-results"]);
    assert_eq!(kinds("head", false), vec!["dirty-checkout"]);
    Ok(())
}

#[test]
fn source_checkout_at_another_commit_fails() {
    let checkouts = [
        Checkout {
            name: "fabro",
            head: "bbb".into(),
            clean: false,
            pin: "bbb",
        },
        Checkout {
            name: "mastra",
            head: "ccc".into(),
            clean: true,
            pin: "aaa",
        },
    ];
    let kinds: Vec<String> = check_checkouts(&checkouts)
        .into_iter()
        .map(|v| format!("{} {} {}", v.kind, v.id, v.detail))
        .collect();
    assert_eq!(
        kinds,
        vec![
            "dirty-checkout fabro checkout has uncommitted files",
            "source-pin mastra checkout is at ccc, manifest pins aaa"
        ]
    );
}
