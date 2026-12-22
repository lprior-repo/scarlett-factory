# Fleet policy simulation

`fleet_trial` deterministically drives the real `scarlett_core::fleet::FleetPlan::build` planner against generated read-only snapshots. Each seed exercises eight bounded cases, then an independent accounting oracle checks selected allocations against active workers, reservations, and the configured hard resource budgets. Every plan is replayed from the exact same snapshot and compared byte-for-byte for determinism.

Run a small smoke sample:

```sh
cargo run -p scarlett-core --example fleet_trial -- --smoke
```

Run the full 100,000-seed simulation (800,000 seeded planner operations):

```sh
cargo run --release -p scarlett-core --example fleet_trial -- --full
```

Replay one failing seed in isolation:

```sh
cargo run --release -p scarlett-core --example fleet_trial -- --seed 123456
```

The error identifies the seed and case/round for deterministic reproduction. `--seed N` runs only seed N and does not require a mode flag. The generated case is not automatically minimized. Ratio boundary checks cover explicit ratio 20 at 19/20/21 observed running Auto workers and default-range ratio 99 at 98/99/100. A separate case confirms Auto reservations do not count toward the SolLow ratio numerator. Generated cases also include valid post-attrition states where existing SolLow exceeds the current running-Auto ceiling; the oracle allows Auto replenishment but rejects any additional SolLow beyond the current ceiling.

The independent oracle checks unique selected owners and work IDs, no capacity or resource-budget overrun, ratio based only on observed running Auto workers, and allocation correspondence with ready backlog. Fixed boundary cases cover duplicate owners, full capacity, exact budget rejection, frozen intake with repair guidance, and deterministic fair-repo ordering. Blocked and parked items must never be selected.

This is a deterministic in-process planner simulation only. It does not test durable writes, cloud/provider execution, lease recovery, stale lease rejection, mass completion, or publication eligibility; those belong to the existing Ledger/runtime path, not this stateless planner.
