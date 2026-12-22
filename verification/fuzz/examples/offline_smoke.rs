use scarlett_contract_fuzz::{
    check_fleet_planner_concurrency, check_fleet_planner_seed, check_js_date_seed,
    check_run_state_seed, check_transition_policy_seed, fuzz_fleet_planner, fuzz_js_date,
    fuzz_run_state_transition, fuzz_transition_policy,
};
use std::fs;
use std::path::Path;

fn main() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus");
    let lanes: [(
        &str,
        fn(&[u8]),
        fn(&[u8]) -> Option<scarlett_contract_fuzz::FleetPlannerCoverage>,
    ); 4] = [
        ("transition_policy", fuzz_transition_policy, |data| {
            check_transition_policy_seed(data);
            None
        }),
        ("run_state_transition", fuzz_run_state_transition, |data| {
            check_run_state_seed(data);
            None
        }),
        ("js_date", fuzz_js_date, |data| {
            check_js_date_seed(data);
            None
        }),
        ("fleet_planner", fuzz_fleet_planner, |data| {
            Some(check_fleet_planner_seed(data))
        }),
    ];
    let mut count = 0usize;
    let mut planner_seeds = 0usize;
    let mut planner_coverage = scarlett_contract_fuzz::FleetPlannerCoverage::default();
    let regression = check_fleet_planner_seed(&[0, 0, 1]);
    assert_eq!(regression.operations, 2);
    assert_eq!(regression.reservations, 1);
    assert_eq!(regression.attritions, 1);
    assert_eq!(regression.planning_errors, 0);
    assert_eq!(regression.successful_plans, 3);
    for seed in 0..8 {
        let result = check_fleet_planner_concurrency(seed);
        assert_eq!(
            result.successful_plans,
            3 * 32 + 1,
            "all concurrent planner runs must complete"
        );
        assert_eq!(
            result.planning_errors,
            3 * 32,
            "each malformed reservation state must be observed"
        );
        assert_eq!(result.reservations, 16);
        assert_eq!(result.attritions, 16);
    }
    for (lane, apply, check_seed) in lanes {
        let mut entries = fs::read_dir(corpus.join(lane))
            .expect("seed corpus is present")
            .map(|entry| entry.expect("corpus entry is readable").path())
            .collect::<Vec<_>>();
        entries.sort();
        assert!(!entries.is_empty(), "{lane} has no seed corpus");
        for path in entries {
            let bytes = fs::read(path).expect("seed is readable");
            assert!(bytes.len() <= 4096, "seed exceeds target input bound");
            if let Some(coverage) = check_seed(&bytes) {
                planner_seeds += 1;
                planner_coverage.operations += coverage.operations;
                planner_coverage.reservations += coverage.reservations;
                planner_coverage.attritions += coverage.attritions;
                planner_coverage.planning_errors += coverage.planning_errors;
                planner_coverage.successful_plans += coverage.successful_plans;
            }
            apply(&bytes);
            count += 1;
        }
    }
    println!(
        "offline fuzz smoke: {count} seeds accepted; fleet planner: {planner_seeds} seeds, {} operations, {} reservations, {} attritions, {} malformed snapshots, {} successful plans",
        planner_coverage.operations,
        planner_coverage.reservations,
        planner_coverage.attritions,
        planner_coverage.planning_errors,
        planner_coverage.successful_plans
    );
}
