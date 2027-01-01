use scarlett_contract_fuzz::{
    FleetPlannerCoverage, check_fleet_planner_concurrency, check_fleet_planner_seed,
    check_js_date_seed, check_run_state_seed, fuzz_fleet_planner, fuzz_js_date,
    fuzz_run_state_transition,
};

const RUN_STATE_SEEDS: &[&[u8]] = &[
    // no prior state
    &[0; 14],
    // external working invoke
    &[2, 0, 1, 1, 0, 0, 0, 0, 7, 1, 2, 0, 0, 0],
    // terminal after a prior move
    &[2, 2, 3, 1, 0, 0, 1, 1, 3, 1, 6, 0, 0, 0],
    // full move window eviction
    &[3, 3, 1, 1, 0, 0, 1, 1, 8, 1, 2, 0, 0, 0, 0, 1],
];

const JS_DATE_SEEDS: &[&[u8]] = &[
    b"2023-02-29T12:34:56Z",
    b"2024-02-29T12:34:56.789Z",
    b"+275760-09-13T00:00:00.000Z",
];

const FLEET_PLANNER_SEEDS: &[&[u8]] = &[
    // duplicate owner recovery
    &[1, 1, 0, 1],
    // duplicate reservation recovery
    &[5, 1, 0, 1],
    // malformed repair
    b"4218",
    // over budget recovery
    &[4, 1, 0, 1],
    // over capacity repair
    &[2, 1, 0, 1],
    // ratio boundary reservation
    &[3, 99, 0, 1],
    // reservation duplicate owner recovery
    &[0, 0, 0, 0],
    // reservation owner recovery
    &[5, 1],
    // reservation ratio boundary
    &[3, 99, 0, 4],
    // reserve, attrit, recover
    &[0, 0, 1],
];

fn main() {
    let regression = check_fleet_planner_seed(&[0, 0, 1]);
    assert_eq!(
        regression.operations, 2,
        "reservation and attrition regression seed did not run"
    );
    assert_eq!(regression.reservations, 1);
    assert_eq!(regression.attritions, 1);
    assert_eq!(regression.planning_errors, 0);
    assert_eq!(regression.successful_plans, 3);
    let mut planner_coverage = FleetPlannerCoverage::default();
    for seed in 0..8 {
        let result = check_fleet_planner_concurrency(seed);
        assert_eq!(
            result.successful_plans,
            3 * 32 / 2 + 1,
            "all concurrent planner runs must complete"
        );
        assert_eq!(
            result.planning_errors,
            3 * 32 / 2,
            "each malformed reservation state must be observed"
        );
        assert_eq!(result.reservations, 16);
        assert_eq!(result.attritions, 16);
        planner_coverage.operations += result.operations;
        planner_coverage.reservations += result.reservations;
        planner_coverage.attritions += result.attritions;
        planner_coverage.planning_errors += result.planning_errors;
        planner_coverage.successful_plans += result.successful_plans;
    }
    for seed in RUN_STATE_SEEDS {
        check_run_state_seed(seed);
        fuzz_run_state_transition(seed);
    }
    for seed in JS_DATE_SEEDS {
        check_js_date_seed(seed);
        fuzz_js_date(seed);
    }
    for seed in FLEET_PLANNER_SEEDS {
        let coverage = check_fleet_planner_seed(seed);
        planner_coverage.operations += coverage.operations;
        planner_coverage.reservations += coverage.reservations;
        planner_coverage.attritions += coverage.attritions;
        planner_coverage.planning_errors += coverage.planning_errors;
        planner_coverage.successful_plans += coverage.successful_plans;
        fuzz_fleet_planner(seed);
    }
    println!(
        "offline fuzz smoke: {} seeds accepted; fleet planner: {} seeds, {} operations, {} reservations, {} attritions, {} malformed snapshots, {} successful plans",
        RUN_STATE_SEEDS.len() + JS_DATE_SEEDS.len() + FLEET_PLANNER_SEEDS.len(),
        FLEET_PLANNER_SEEDS.len(),
        planner_coverage.operations,
        planner_coverage.reservations,
        planner_coverage.attritions,
        planner_coverage.planning_errors,
        planner_coverage.successful_plans
    );
}
