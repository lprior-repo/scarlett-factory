# Bounded contract fuzzing

Four independent libFuzzer targets exercise Scarlett's public deterministic contracts:

- `transition_policy`: bounded JSON inputs; accepted policy values must satisfy the public allow/reject constraints and round-trip through canonical serialization.
- `run_state_transition`: short byte-generated inputs drive `after_move`; accepted moves are recorded or correctly deduplicated, replay is idempotent, and serialized state round-trips.
- `js_date`: arbitrary UTF-8 date strings; parsed instants stay within the ECMAScript time clip and canonical ISO output parses back to the same millisecond.
- `fleet_planner`: bounded operation bytes drive reservation, attrition, backlog, intake and worker transitions against the production FleetPlan API. Each state is planned twice for exact determinism; a separate checked-arithmetic oracle rejects malformed snapshots and verifies owner/work uniqueness, available capacity, observed-running-Auto SolLow ratio, resource budgets, and frozen-intake behavior. Seeds include duplicate owners, over-capacity and over-budget snapshots, ratio boundaries, reservation accounting, and malformed-state recovery. The smoke also launches four concurrent planners over one immutable snapshot and requires identical plans.

Each harness ignores inputs above 4096 bytes. The state lane derives its complete previous state and transition arguments from a fixed-width prefix, so runtime and allocation are bounded; malformed parser inputs are normal rejections. The planner lane processes at most 32 operations with at most 32 workers, reservations and backlog entries; malformed snapshots are expected rejections checked against an independent accounting oracle. The targets only call pure local contract code and use no network, secrets, files, or host capabilities.

The seed files cover valid and invalid policy forms, Unicode trimming, leap dates, a time-clip boundary, state-transition paths, and planner reservation/attrition, invalid snapshot, recovery and ratio-boundary paths. The offline deterministic replay (without libFuzzer or network access) is:

```sh
CARGO_NET_OFFLINE=true cargo run --offline --manifest-path verification/fuzz/smoke/Cargo.toml
```

When `cargo-fuzz` and its pinned `libfuzzer-sys` dependency are available, run a bounded target, for example:

```sh
CARGO_NET_OFFLINE=true cargo fuzz run fleet_planner -- -max_total_time=30 -timeout=2 -max_len=4096 -rss_limit_mb=1024
```

To fuzz the other public contracts, replace the target with `transition_policy`, `run_state_transition` or `js_date`. No fuzz campaign was run here. Scoped verification commands are `CARGO_NET_OFFLINE=true cargo run --offline --manifest-path verification/fuzz/smoke/Cargo.toml` for deterministic regression replay, `CARGO_NET_OFFLINE=true cargo fuzz run fleet_planner -- -runs=1000 -max_len=4096 -rss_limit_mb=1024` for a bounded libFuzzer smoke when nightly and cargo-fuzz are available, and `CARGO_NET_OFFLINE=true cargo run --offline --manifest-path crates/scarlett-core/Cargo.toml --example fleet_trial -- --smoke` for the existing deterministic production-planner integration trial.
