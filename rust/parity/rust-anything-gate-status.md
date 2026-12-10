# Rust Anything gate status

## Scope and result

Measured the worktree `gap/config-providers` (base `a42778ba`) with Rust Anything 5.1.1. The checked Rust Anything unit is `rust/review-approval-rs` (`scripts/review-approval/`); the native HTTP executable is `rust/app` (`dev`). This slice ports the web config-provider catalog and Mastra Gateway routes natively; no gate configuration was changed.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched.**

**Native app replay: PASS, 134/134 cases passed; 0 failed; 0 fallback.** Native-only mode disables the Node comparison fallback, so unmatched requests reach the native 501 fallback; none do. This app replay result is distinct from the passing per-unit Rust Anything gate.

## Exact commands

Run from the worktree root (`/home/lewis/src/isoloated/gap-config-providers`):

```sh
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR=/home/lewis/src/scarlett-port-lab/gap-config-providers-target
export TMPDIR=/home/lewis/src/scarlett-port-lab/gap-config-providers-tmp
export RUSTC_WRAPPER=
cd /home/lewis/src/isoloated/gap-config-providers

cargo build --offline --locked --manifest-path rust/app/Cargo.toml
mise exec node@20.20.2 -- rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205
mise exec node@20.20.2 -- rust-anything log . --json
mise exec node@20.20.2 -- rust-anything report rust/review-approval-rs --json --out /tmp/scarlett-rust-anything-gate-report
```

The native app replay runs inside `bwrap --unshare-net` with a fresh disposable PostgreSQL cluster; `rust/parity/run-rust-anything-app-replay.sh` provisions it at `SCARLETT_REPLAY_PG_PORT` and resets only the synthetic `scarlett_rust_parity` database. Replay environment: `SCARLETT_REPLAY_PORT=4544`, `SCARLETT_REPLAY_PG_PORT=55454`, `SCARLETT_NATIVE_BINARY="$CARGO_TARGET_DIR/debug/dev"`, `CARGO_TARGET_DIR`. The runner invokes:

```sh
SCARLETT_REPLAY_PORT=4544 SCARLETT_REPLAY_PG_PORT=55454 SCARLETT_NATIVE_BINARY="$CARGO_TARGET_DIR/debug/dev" \
  rust/parity/run-rust-anything-app-replay.sh --ui-dist "$UI_DIST" --timeout 120
```

The runner initializes the cluster with `initdb -D "$case_dir/pgdata" --auth=trust --username=factory`, starts `pg_ctl` with `-o "-h 127.0.0.1 -p $SCARLETT_REPLAY_PG_PORT -c unix_socket_directories=''"` (port `55454` for this slice), then stops it after replay. An initial replay attempt without the required disposable-DB opt-in was refused by the recorded `db_reset` guard and is not counted as a replay result.

## Unit gate checks

All checks passed:

| Check | Result | Evidence |
|---|---|---|
| fmt | PASS | formatted |
| clippy | PASS | no warnings |
| cargo test | PASS | passed |
| unsafe | PASS | 5 unsafe uses, each with a `// SAFETY:` comment |
| lockfile | PASS | Cargo.lock matches Cargo.toml |
| advisories | PASS | cargo-deny reports advisories (warning): `futures-util`/`serde_core` dependency tree; port source unaffected |
| ported | PASS | no `unimplemented!`, `todo!` or panic-only port body |
| size | PASS | 66 Rust lines / 18 TypeScript/JavaScript lines (3.7x) |
| literals | PASS | no recorded values written into the port |
| runtime | PASS | no program started, library loaded, or external/recording file included |
| spawns | PASS | port starts no other program |
| tests | PASS | 2 tests, 2 assertions |
| error cases | PASS | original fails on purpose nowhere |
| panics | PASS | no unwrap/expect/panic where the original returns an error |
| build | PASS | built `rust/review-approval-rs/review_approval_rs.node` |
| recording | PASS | 289 recorded, unchanged; 289 generated, 0 dropped |
| coverage | PASS | every export has a recorded case |
| api | PASS | export `approvesCurrentHead` |
| behavior | PASS | 289/289 cases match |
| held-out | PASS | 50 fresh + 50 perturbed inputs match (seed `20261205`) |

Gate JSON: `port=4207c54c0184a376`, `passed=true`, `failed=[]`, 20/20 checks. The port source is unchanged since `4adc15bb`; the wire shim `index.cjs` and original `eligibility.ts` (both removed by `049d691d`) were restored so the original-vs-port comparison runs.

## Native app replay result

The full replay covers 134 recorded HTTP cases in `rust/app-cases/http/*.toml`; all pass with the Node fallback disabled (`fallback.rate = 0.0`). The prior 107 disabled-original 501 fallbacks are resolved and no case regressed. `cargo clippy --all-targets -- -D warnings` is clean and `cargo test` for `rust/app` passes (317 passed, 0 failed).

## Config providers and Mastra Gateway slice

This slice ports the web config-provider catalog and Mastra Gateway routes from `node_modules/@mastra/factory/dist/routes/config.js` (810-1160) and `provider-credentials.js`:

- `GET /web/config/providers` — provider inventory that lists the mastra gateway credential and includes `orgKeyAdmin` only on a local request.
- `GET|PUT|DELETE /web/config/providers/{provider}/key` — credential key endpoints.
- `/web/config/custom-providers` and `/web/config/custom-providers/{id}` — custom provider family.
- `POST /web/config/providers/mastra/connect` and `GET /web/config/providers/mastra/credits` — Mastra Gateway connect and credits.

Before this slice these routes were 501 gaps (`rust/parity/ui-native-only-gaps.md`, `rust/parity/web-route-native-gaps.md`). A fresh original-vs-native capture of 53 requests (`rust/parity/capture-web-config-providers.sh`, pin `rust/parity/web-config-providers-original.json`) reports `Matched 53`: every native response matches the recorded TypeScript original on status, headers, and body. The full app replay stays at 134/134.

The UI native-only smoke (`rust/parity/run-ui-native-only-smoke.sh`) drives the built scarlett-web UI in headless Chromium against the native binary inside `bwrap --unshare-net` with a disposable PostgreSQL cluster: the factory onboarding renders, the driver records 65 requests with 0 failures, the Rust Anything fallback log stays empty, and the reporter emits `All routes succeeded`.

## Report subcommand

`rust-anything report rust/review-approval-rs --json --out /tmp/scarlett-rust-anything-gate-report` reported 289 cases / 289 matched, exact comparison, 0 fallback cases, and `enabled=false`. Its measured benchmark was 17x slower (geometric mean; Rust ~412 ns vs original ~25 ns per call); this performance result does not change the passing behavior gate.
