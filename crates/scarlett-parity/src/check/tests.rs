use super::{ActualPins, CheckInput, Violation, check, check_pins};
use crate::error::ParityError;
use crate::extract::{Extracted, SourceSet};
use crate::manifest::Manifest;
use crate::row::{Row, Status};
use crate::source::{SOURCES, Source};
use crate::tests_index::{PassedTests, TestInventory};
use std::path::Path;

fn row(key: &str, status: Status, tests: &[&str], notes: &str) -> Row {
    let mut row = Row::pending(&Extracted { source: Source::FabroApi, key: key.into(), area: "a".into(), location: "l".into(), title: "t".into() });
    row.status = status;
    row.tests = tests.iter().map(|t| t.to_string()).collect();
    row.notes = notes.to_string();
    row
}

fn manifest(count: usize) -> Manifest {
    let mut manifest = Manifest { reference_sha256: "sum".into(), ..Manifest::default() };
    for source in SOURCES {
        manifest.counts.insert(source, if source == Source::FabroApi { count } else { 0 });
    }
    manifest
}

fn inventory() -> TestInventory {
    let mut inventory = TestInventory::default();
    inventory.add("scarlett_flow", "does_it");
    inventory
}

fn passed() -> Result<PassedTests, ParityError> {
    let text = "Running unittests src/lib.rs (target/debug/deps/scarlett_flow-abc1)\ntest m::does_it ... ok\n";
    PassedTests::parse(Path::new("p"), text)
}

fn run(rows: &[Row], count: usize, live: &[SourceSet], passed: Option<&PassedTests>) -> Vec<String> {
    let manifest = manifest(count);
    let inventory = inventory();
    let input = CheckInput { rows, manifest: &manifest, live, reference_sha256: "sum", inventory: &inventory, passed };
    check(&input).into_iter().map(|Violation { kind, id, .. }| format!("{kind} {id}")).collect()
}

fn live(keys: &[&str]) -> Vec<SourceSet> {
    let rows = keys.iter().map(|key| Extracted { source: Source::FabroApi, key: key.to_string(), area: "a".into(), location: "l".into(), title: "t".into() }).collect();
    vec![SourceSet { source: Source::FabroApi, rows }]
}

const GOOD: &str = "scarlett_flow::m::does_it";

#[test]
fn fully_covered_row_passes() -> Result<(), ParityError> {
    let rows = [row("GET /", Status::Covered, &[GOOD], "")];
    let passed = passed()?;
    assert_eq!(run(&rows, 1, &live(&["GET /"]), Some(&passed)), Vec::<String>::new());
    Ok(())
}

#[test]
fn pending_row_fails() {
    let rows = [row("GET /", Status::Pending, &[], "")];
    assert_eq!(run(&rows, 1, &[], None), vec!["pending fabro-api:GET /"]);
}

#[test]
fn missing_test_fails() {
    let rows = [row("GET /", Status::Covered, &["scarlett_flow::m::absent"], "")];
    assert_eq!(run(&rows, 1, &[], None), vec!["missing-test fabro-api:GET /"]);
}

#[test]
fn covered_without_any_test_fails() {
    let rows = [row("GET /", Status::Covered, &[], "")];
    assert_eq!(run(&rows, 1, &[], None), vec!["covered-without-test fabro-api:GET /"]);
}

#[test]
fn proposed_exclusion_fails_but_approved_with_reason_passes() {
    let proposed = [row("GET /", Status::ProposedExclusion, &[], "why")];
    assert_eq!(run(&proposed, 1, &[], None), vec!["unapproved-exclusion fabro-api:GET /"]);
    let approved = [row("GET /", Status::ApprovedExclusion, &[], "out of scope")];
    assert_eq!(run(&approved, 1, &[], None), Vec::<String>::new());
    let bare = [row("GET /", Status::ApprovedExclusion, &[], "")];
    assert_eq!(run(&bare, 1, &[], None), vec!["exclusion-without-reason fabro-api:GET /"]);
}

#[test]
fn removed_upstream_row_fails() {
    let rows = [row("GET /", Status::ApprovedExclusion, &[], "x"), row("GET /gone", Status::ApprovedExclusion, &[], "x")];
    assert_eq!(run(&rows, 2, &live(&["GET /"]), None), vec!["count-mismatch fabro-api", "removed-upstream fabro-api:GET /gone"]);
}

#[test]
fn upstream_row_absent_from_ledger_fails() {
    let rows = [row("GET /", Status::ApprovedExclusion, &[], "x")];
    assert_eq!(run(&rows, 1, &live(&["GET /", "GET /new"]), None), vec!["count-mismatch fabro-api", "missing-row fabro-api:GET /new"]);
}

#[test]
fn duplicate_id_fails() {
    let rows = [row("GET /", Status::ApprovedExclusion, &[], "x"), row("GET /", Status::ApprovedExclusion, &[], "x")];
    assert_eq!(run(&rows, 2, &[], None), vec!["duplicate-id fabro-api:GET /"]);
}

#[test]
fn wrong_count_fails() {
    let rows = [row("GET /", Status::ApprovedExclusion, &[], "x")];
    assert_eq!(run(&rows, 5, &[], None), vec!["count-mismatch fabro-api"]);
}

#[test]
fn existing_test_that_did_not_pass_fails() -> Result<(), ParityError> {
    let rows = [row("GET /", Status::Covered, &[GOOD], "")];
    let other = PassedTests::parse(Path::new("p"), "Running x (target/debug/deps/other-ab)\ntest t ... ok\n")?;
    assert_eq!(run(&rows, 1, &[], Some(&other)), vec!["test-not-passed fabro-api:GET /"]);
    Ok(())
}

#[test]
fn source_checkout_at_another_commit_fails() {
    let mut manifest = manifest(1);
    manifest.mastra_pin = "aaa".into();
    manifest.fabro_pin = "bbb".into();
    let pins = ActualPins { fabro: Some("bbb".into()), mastra: Some("ccc".into()) };
    let kinds: Vec<String> = check_pins(&manifest, &pins).into_iter().map(|v| format!("{} {} {}", v.kind, v.id, v.detail)).collect();
    assert_eq!(kinds, vec!["source-pin mastra checkout is at ccc, manifest pins aaa"]);
}
