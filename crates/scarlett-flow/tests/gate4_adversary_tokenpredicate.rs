use scarlett_flow::expr::parse;
use scarlett_flow::program::Program;
use serde_json::{Value, json};

fn compiled(source: &str) -> Program {
    let expression = parse(source).unwrap_or_else(|error| panic!("parse {source:?}: {error}"));
    Program::compile(&expression).unwrap_or_else(|error| panic!("compile {source:?}: {error}"))
}

fn context(status: &str, attempt: u64, generation: u64) -> Value {
    json!({
        "status": status,
        "attempt": attempt,
        "generation": generation,
        "token": {"attempt": attempt, "generation": generation}
    })
}

#[test]
fn timed_out_and_failure_predicates_are_status_specific() {
    let timed_out = compiled("timed_out() && attempt == 2 && generation == 7");
    let failure = compiled("failure() && !timed_out() && attempt == 2 && generation == 7");
    assert_eq!(
        timed_out.evaluate(&context("timed_out", 2, 7)),
        Ok(json!(true))
    );
    assert_eq!(
        timed_out.evaluate(&context("failure", 2, 7)),
        Ok(json!(false))
    );
    assert_eq!(failure.evaluate(&context("failure", 2, 7)), Ok(json!(true)));
    assert_eq!(
        failure.evaluate(&context("timed_out", 2, 7)),
        Ok(json!(false))
    );
}

#[test]
fn partial_and_full_success_use_attempt_and_generation_without_time() {
    let predicate =
        compiled("(partial_success() && attempt == 3) || (full_success() && generation == 9)");
    assert_eq!(
        predicate.evaluate(&context("partial_success", 3, 1)),
        Ok(json!(true))
    );
    assert_eq!(
        predicate.evaluate(&context("success", 1, 9)),
        Ok(json!(true))
    );
    assert_eq!(
        predicate.evaluate(&context("partial_success", 1, 9)),
        Ok(json!(false))
    );
    assert_eq!(
        predicate.evaluate(&context("success", 3, 1)),
        Ok(json!(false))
    );
}

#[test]
fn cancelled_or_skipped_predicates_respect_and_branch_fields() {
    let predicate = compiled("cancelled() || (skipped() && attempt == 4 && generation == 12)");
    assert_eq!(
        predicate.evaluate(&context("cancelled", 0, 0)),
        Ok(json!(true))
    );
    assert_eq!(
        predicate.evaluate(&context("skipped", 4, 12)),
        Ok(json!(true))
    );
    assert_eq!(
        predicate.evaluate(&context("skipped", 4, 11)),
        Ok(json!(false))
    );
    assert_eq!(
        predicate.evaluate(&context("failure", 4, 12)),
        Ok(json!(false))
    );
}

#[test]
fn predicate_names_are_case_sensitive_at_load() {
    for source in [
        "Timed_out()",
        "FAILURE()",
        "Attempt == 2",
        "Generation == 7",
        "Cancelled() || skipped()",
    ] {
        let rejected = parse(source).and_then(|parsed| Program::compile(&parsed).map(|_| ()));
        assert!(rejected.is_err(), "{source}");
    }
}
