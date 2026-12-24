# Scarlett production policy and guards: Kani

This standalone Cargo package includes production code by path: `crates/scarlett-core/src/guards.rs`, `crates/scarlett-core/src/fleet/model.rs`, and `crates/scarlett-core/src/fleet/planner.rs`. The `src/fleet.rs` adapter exposes production fleet types because Rust resolves child modules relative to the including module. No fleet policy or planner logic is copied. This package is outside the root and `rust/verified-factory` Cargo workspaces.

## Focused commands

From the repository root, with the pinned Rust toolchain and Kani installed, run each selected harness individually. Each command below runs serially under a 24 GiB memory cgroup cap with swap disabled:

```sh
run_kani() {
  systemd-run --user --scope --collect \
    -p MemoryHigh=20G -p MemoryMax=24G -p MemorySwapMax=0 \
    cargo kani --manifest-path "$PWD/verification/kani/Cargo.toml" -j 1 \
      --harness "proofs::$1"
}

run_kani sol_low_trial_ratio_uses_only_running_auto_at_19_20_boundary
run_kani sol_low_default_ratio_uses_only_running_auto_at_98_99_boundary
run_kani sol_low_reservation_overflow_rejects_without_wrapping
run_kani sol_low_trial_running_and_reserved_workers_obey_19_20_boundary
run_kani sol_low_default_running_and_reserved_workers_obey_98_99_boundary
run_kani sol_low_trial_policy_constructor_rejects_ratios_21_through_98
run_kani sol_low_default_policy_constructor_accepts_all_supported_ratios
run_kani sol_low_ratio_counts_running_and_reserved_denominator_but_not_reserved_auto
run_kani sol_low_planner_capacity_exhaustion_is_exactly_one_worker
run_kani planner_rejects_over_capacity_snapshot
run_kani planner_rejects_invalid_global_capacity
run_kani planner_selects_sol_low_only_with_running_auto_and_respects_reservations
run_kani planner_default_sol_low_boundary_uses_running_auto_only
run_kani resource_multiplication_checks_all_dimensions_for_overflow
run_kani resource_addition_checks_all_dimensions_for_overflow
run_kani global_capacity_remaining_is_bounded_and_rejects_exhaustion_overflow
```

The existing guard harnesses use the same function, e.g. `run_kani credit_guard_enforces_all_boundaries`. Harness inventory can be listed from the package directory with `cargo kani list --format json`.

## Fleet harnesses

- `proofs::sol_low_trial_ratio_uses_only_running_auto_at_19_20_boundary`: over arbitrary `u32` running-Auto and active-SolLow counts, checks the production 20:1 helper against integer division; covers the 19/20 Auto and allowed/exhausted SolLow boundaries.
- `proofs::sol_low_default_ratio_uses_only_running_auto_at_98_99_boundary`: same helper property for the default 99:1 ratio and 98/99 boundary.
- `proofs::sol_low_reservation_overflow_rejects_without_wrapping`: checks that production checked addition of running and reserved SolLow counts rejects overflow and otherwise applies the 20:1 limit.
- `proofs::sol_low_trial_running_and_reserved_workers_obey_19_20_boundary`: asserts 19 Auto rejects SolLow and 20 Auto admits one; asserts both one running SolLow and one reserved SolLow exhaust capacity. Its cover confirms the admission boundary is reachable; rejection evidence comes from assertions.
- `proofs::sol_low_default_running_and_reserved_workers_obey_98_99_boundary`: asserts 98 Auto rejects SolLow and 99 Auto admits one; asserts both one running SolLow and one reserved SolLow exhaust capacity. Its cover confirms the admission boundary is reachable; rejection evidence comes from assertions.
- `proofs::sol_low_trial_policy_constructor_rejects_ratios_21_through_98`: exercises production policy construction throughout the unsupported ratio gap; covers 21 and 98.
- `proofs::sol_low_default_policy_constructor_accepts_all_supported_ratios`: exercises production construction for every `u16` ratio from 99 through `u16::MAX`; covers 99.
- `proofs::sol_low_ratio_counts_running_and_reserved_denominator_but_not_reserved_auto`: checks the production three-count helper over arbitrary `u32` values, including sum-overflow rejection and running/reserved SolLow consumption. Tuple covers establish input reachability; assertions check the returned admission result.
- `proofs::sol_low_planner_capacity_exhaustion_is_exactly_one_worker`: uses production planner snapshots to check SolLow admission at 20 running Auto and rejection at 19, plus Auto selection at capacity and rejection when running plus reserved slots exhaust the global cap.
- `proofs::planner_rejects_over_capacity_snapshot`: checks the exact `OverCapacity { used: 2, cap: 1 }` result from the production planner.
- `proofs::planner_rejects_invalid_global_capacity`: checks exact `InvalidGlobalCap(0)` rejection from the production planner.
- `proofs::planner_selects_sol_low_only_with_running_auto_and_respects_reservations`: checks using production planner snapshots that a reservation blocks trial SolLow at 20 running Auto, 19 running Auto rejects it, and 20 running Auto without an active SolLow admits it.
- `proofs::planner_default_sol_low_boundary_uses_running_auto_only`: checks the production planner at 98/99 running Auto for the default 99:1 policy.
- `proofs::resource_multiplication_checks_all_dimensions_for_overflow`: checks production reservation-resource multiplication for all resource fields and all `u16` slot counts, including each overflow branch.
- `proofs::resource_addition_checks_all_dimensions_for_overflow`: checks production checked resource addition over full-domain inputs, including each component's overflow branch.
- `proofs::global_capacity_remaining_is_bounded_and_rejects_exhaustion_overflow`: constrains only the cap to the production range 1..=400 and checks arbitrary active-slot counts, exact exhaustion, and exact over-capacity rejection.

The capacity harness constrains `cap` to the valid range `1..=400`, with endpoint covers. Constructor harnesses constrain the ratio only to the documented unsupported gap or supported default range and cover the endpoints. Worker/reservation counts and resource inputs are otherwise arbitrary. There are no stubs, contracts, unsafe blocks, or harness-local loops. Fleet harnesses have not been Kani-verified.

## Unwind bounds

Kani's default unwinding is one iteration, which cannot execute the `Vec` allocations, `format!` formatting, or the planner's internal loops. Harnesses that build snapshots or call `FleetPlan::build` therefore carry explicit `#[kani::unwind(...)]` attributes sized to their concrete loop bounds (worker/reservation construction plus planner internals), so the checks are sound rather than silently truncated. Pure-arithmetic harnesses over fixed-size data (`sol_low_*` ratio helpers, `resource_*` overflow checks, `credit_guard_*`, `generation_*`, `stale_generation_*`, `publication_requires_*`, `recovery_refunds_*`) stay on the default unwind because they contain no loops or heap allocation; if CBMC reports an unwinding assertion on any of them, add an explicit bound rather than raising the global default.

## Historical guard-only evidence

The historical evidence below refers only to an earlier guard-only package state and a different checkout path; it does not verify the fleet harnesses in this checkout.

- Historical guard-only verification reported five harnesses passed with Kani 0.68.0 / CBMC 6.11.0 under a 20G/24G memory scope. No current Kani result is claimed here.

## Existing guard harnesses and limits

- `proofs::credit_guard_enforces_all_boundaries`: production credit eligibility over arbitrary `u32` inputs, including zero-cost, dependency, exhausted-credit, and insufficient-credit rejection.
- `proofs::generation_increment_rolls_over_without_wrapping`: production checked generation increment over every `u64` value.
- `proofs::stale_generation_is_rejected`: production current-fence and publish guards, including matching-positive and stale/zero rejected cases.
- `proofs::publication_requires_current_verified_matching_artifact`: production publication predicate and each conjunct, with reachable verification-failure and tree-mismatch rejection.
- `proofs::recovery_refunds_credit_and_fences_the_old_attempt`: a bounded two-attempt consumer trace using production eligibility and generation guards. Its one-credit bookkeeping is harness modeling, not a claim that the pure guard module implements runtime recovery or concurrency.

The recovery trace assumes only that two generation increments fit; covers establish reachability of the first and last admissible generation. The credit harness covers a dependency-ready task with zero credits; the other guard harnesses use no assumptions. These are bounded checks of pure guards and one modeled trace, not end-to-end, concurrent, temporal, or unbounded workflow proofs.

## Dispatch slot planning

`src/dispatch_proofs.rs` checks the dispatcher's cycle planning from
`crates/scarlett-core/src/contracts/factory_dispatch_{policy,cycle,errors}.rs`,
included by path under the `crate::contracts` module path they use in
scarlett-core (`src/contracts/` only anchors those paths). For any slots in
use and any limits within the bounds in the file, a cycle never books a lane
past its cap, a lane already over its cap does not grow, partial claims keep
the caps, `can_reserve` and `additions_to` agree with the caps, and a release
lowers only its own lane without underflow. Each harness verifies in seconds:

```sh
run_dispatch_kani() {
  cargo kani --manifest-path "$PWD/verification/kani/Cargo.toml" -j 1 \
    --harness "dispatch_proofs::$1"
}

run_dispatch_kani full_cycle_plan_never_overbooks_a_lane
run_dispatch_kani partial_claims_never_overbook_a_lane
run_dispatch_kani reservation_checks_match_the_caps
run_dispatch_kani release_lowers_only_its_lane_without_underflow
```
