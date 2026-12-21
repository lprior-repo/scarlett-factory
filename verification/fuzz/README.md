# Bounded contract fuzzing

Three independent libFuzzer targets exercise Scarlett's public deterministic contracts:

- `transition_policy`: bounded JSON inputs; accepted policy values must satisfy the public allow/reject constraints and round-trip through canonical serialization.
- `run_state_transition`: short byte-generated inputs drive `after_move`; accepted moves are recorded or correctly deduplicated, replay is idempotent, and serialized state round-trips.
- `js_date`: arbitrary UTF-8 date strings; parsed instants stay within the ECMAScript time clip and canonical ISO output parses back to the same millisecond.

Each harness ignores inputs above 4096 bytes. The state lane derives its complete previous state and transition arguments from a fixed-width prefix, so runtime and allocation are bounded; malformed parser inputs are normal rejections. Targets only call pure local contract code and use no network, secrets, files, or host capabilities.

The seed files cover valid and invalid policy forms, Unicode trimming, leap dates, a time-clip boundary and several state-transition paths. The offline deterministic replay (without libFuzzer or network access) is:

```sh
CARGO_NET_OFFLINE=true cargo run --offline --manifest-path verification/fuzz/smoke/Cargo.toml
```

When `cargo-fuzz` and its pinned `libfuzzer-sys` dependency are available, run a bounded target, for example:

```sh
CARGO_NET_OFFLINE=true cargo fuzz run transition_policy -- -max_total_time=30 -timeout=2 -max_len=4096 -rss_limit_mb=1024
```

To fuzz the other public contracts, replace the target with `run_state_transition` or `js_date`. The fuzz campaign has not been run. The offline smoke command is provided for later verification.
