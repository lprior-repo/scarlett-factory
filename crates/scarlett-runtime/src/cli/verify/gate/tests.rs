use super::*;

fn output(stdout: &str, stderr: &str) -> JobOutcome {
    JobOutcome { status: JobStatus::Succeeded, stdout: stdout.into(), stderr: stderr.into(),
        exit_code: Some(0), duration_millis: 60_000, process_group: None }
}

fn result(step: Step, out: &JobOutcome, policy: &Policy) -> Result<Value, Status> {
    let mut row = Row { step, status: Status::NotRun, target: None, duration_ms: 0,
        diagnostic: None, counts: json!({}), index: 0 };
    verdict::assess(&mut row, out, policy)?;
    Ok(row.counts)
}

#[test]
fn core_contract_precedes_rest_and_clean_build_precedes_merge() {
    let policy = Policy::default();
    let clauses = ["contract::reads".to_owned()];
    let steps = plan(&policy, &clauses, true, true, true);
    let required: Vec<_> = steps.iter().filter(|r| r.status == Status::NotRun).map(|r| r.step).collect();
    use Step::*;
    assert_eq!(required, [Format, Check, Clippy, ContractTests, ClauseTests, RemainingTests, DocTests,
        Properties, Mutants, Miri, Semver, Deny, Audit, CleanCheck, CleanTests, MoonCi]);
    let incubation = Policy { domain: Domain::Incubation, ..policy };
    let steps = plan(&incubation, &[], false, false, false);
    let required: Vec<_> = steps.iter().filter(|r| r.status == Status::NotRun).map(|r| r.step).collect();
    assert_eq!(required, [Format, Check, Clippy, RemainingTests, Properties, CleanCheck, CleanTests]);
}

#[test]
fn mutation_score_requires_complete_changed_code_evidence() {
    let policy = Policy::default();
    let report = |caught: u64, missed: u64| json!([vec![0;10], {"caught":caught,"missed":missed,
        "total_mutants":10,"timeout":0,"unviable":0,"success":0,"end_time":"done"}]).to_string();
    assert_eq!(result(Step::Mutants, &output(&report(9,1), ""), &policy), Ok(json!({"caught":9,"missed":1})));
    for data in [report(8,2), report(9,0), String::new()] {
        assert_eq!(result(Step::Mutants, &output(&data,""), &policy), Err(Status::Failed));
    }
}

#[test]
fn missing_tools_and_silent_property_runs_never_pass() {
    let policy = Policy::default();
    let mut missing = output("", "error: no such command: nextest");
    missing.exit_code = Some(101);
    missing.status = JobStatus::Failed { code: Some(101) };
    assert_eq!(result(Step::Properties, &missing, &policy), Err(Status::Unavailable));
    assert_eq!(result(Step::Properties, &output("", "Summary [0s] 0 tests run: 0 passed"), &policy), Err(Status::Failed));
    assert_eq!(result(Step::Properties, &output("", "Summary [0s] 1 test run: 1 passed, 3 skipped"), &policy),
        Ok(json!({"passed":1,"cases":1000})));
    assert_eq!(result(Step::Fuzz, &output("", "Done 200 runs in 59 second(s)"), &policy), Err(Status::Failed));
    assert_eq!(result(Step::Kani, &output("0 harnesses", ""), &policy), Err(Status::Failed));
}

#[test]
fn measured_latency_and_allocations_are_independent_limits() -> Result<()> {
    let policy: Policy = serde_json::from_value(json!({"domain":"core","benchmarks":[{"target":"serve",
        "clause":"read","p50_ns":110,"p99_ns":110,"baseline_p50_ns":100,"baseline_p99_ns":100,"allocations":1}]}))?;
    let bench = |ns: u64, alloc: u64| {
        let data = json!({"iters":vec![2;100],"times":vec![ns*2;100]});
        result(Step::Benchmarks, &output(&format!("allocations: {alloc}\n{data}"), ""), &policy)
    };
    assert_eq!(bench(102,1), Ok(json!({"p50Ns":102,"p99Ns":102,"allocations":1})));
    assert_eq!(bench(103,1), Err(Status::Failed));
    assert_eq!(bench(100,2), Err(Status::Failed));
    Ok(())
}

#[test]
fn clean_test_comparison_ignores_order_not_substitutions() {
    let warm = "test a ... ok\ntest b ... ok";
    assert!(verdict::same_tests(warm, "test b ... ok\ntest a ... ok"));
    assert!(!verdict::same_tests(warm, "test b ... ok\ntest c ... ok"));
}

#[test]
fn projection_withholds_untrusted_diagnostics_and_extra_counters() -> Result<()> {
    let rows = permitted_steps(&json!([{"step":"contract_tests","status":"failed","durationMs":59,
        "diagnostic":"hidden details","counts":{"hidden":1000},"stderr":"hidden"}])).ok_or("projection failed")?;
    let line = rows.first().ok_or("missing failed contract")?;
    assert_eq!(line["durationMs"], 59);
    assert!(line["diagnostic"].as_str().is_some_and(|s| s.contains("withheld")));
    assert!(!line.to_string().contains("hidden"));
    Ok(())
}
