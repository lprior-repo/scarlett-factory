# LAND-REPORT — land/route-event-misc

- Worktree: `~/src/isoloated/route-event-misc`
- Branch: `land/route-event-misc-gated` (not pushed; main checkout index untouched)
- Base at dispatch: `origin/main` = `171e6ba2`
- Mid-flight: parent landed `land/harness` on main as `cd95c65c`; per instruction, merged it into this branch after the first merge and re-ran all gates on the combined tip.

## Merge commits

| # | sha | subject | parents |
|---|-----|---------|---------|
| 1 | `f23dae42` | Merge land/route-event-misc: route-event and misc routes, board-engine actors, run-start-prepare and replay parity | `171e6ba2` + `4fb659f6` |
| 2 | `7481f8af` | Merge land/harness: harness recorder, session recovery and suspended-run parity | `f23dae42` + `cd95c65c` |

Merge 2 base (`git merge-base f23dae42 cd95c65c`) = `171e6ba2`; ours = `f23dae42`, theirs = `cd95c65c`.

## Merge 1 (route-event-misc) conflicts

- `rust/review-approval-rs/src/lib.rs` — SAFETY comments stripped repo-wide on main vs restored on branch → kept ours (main already restores these). Known pre-existing red `unsafe-check` SAFETY comments ignored.

Merge-1 gates (at `f23dae42`): app build OK; rust-anything gate 20/20; app replay 138/138, 0 fallback; `clippy --all-targets -- -D warnings` clean for all 9 touched crates; tests green (mastra-pg om_lifecycle 12/12 on disposable PG lab; factory-turn sandbox_runner_cancel 1/1 on rustup 1.97.1 toolchain).

## Merge 2 (harness) conflicts — 19 files, per-file resolution

Policy: formatting→ours; new logic/behavior/visibility→theirs; comment-only delete-vs-add→ours; uncertain→ours; shared files get true 3-way read. Post-resolution: `strip-comments.sh` on every merge-touched source (149 files, idempotency verified first), `.sh` exec-bit restore (114 files), `cargo fmt` per touched crate.

| File | Resolution |
|------|------------|
| `rust/app/Cargo.lock` | theirs (cd95 lock; `--locked` build green) |
| `rust/mastra-pg/src/lib.rs` | true 3-way: keep ours mod decls (`factory_dispatch_admission`, `factory_run_start`, `thread_transfer`) + add theirs `thread_session_store`; fmt |
| `rust/parity/factory-router.rs` | theirs |
| `rust/parity/factory-source-control-sessions.rs` | theirs |
| `rust/parity/factory-spa.rs` | ours/base — rerere prior resolution, verified against :2/:3 |
| `rust/parity/factory-units.rs` | theirs (ours==base; `super::raw_uri(request)`) |
| `rust/parity/replay-factory-source-control.sh` | theirs (harness infra; references the fixtures below) |
| `rust/parity/replay-gitlab-project-identities.sh` | theirs |
| `rust/parity/run-all-replays.sh` | blend: harness runner infra (free-ports/reflink/disposable-DB) + ours' unique case registrations |
| `rust/parity/run-factory-intake-catalog-http-oracle.sh` | theirs |
| `rust/parity/run-factory-mastra-api-datasets-http-oracle.sh` | blend: rerere harness bwrap lab wiring + ours' cases (TMPDIR staging line dropped) |
| `rust/parity/run-factory-mastra-api-gate-http-oracle.sh` | theirs |
| `rust/parity/run-factory-mastra-api-observability-http-oracle.sh` | theirs |
| `rust/parity/run-factory-mastra-api-vector-http-oracle.sh` | theirs |
| `rust/parity/run-factory-unknown-route-http-oracle.sh` | theirs |
| `rust/parity/run-factory-webhook-ingress-comparison.sh` | ours |
| `rust/parity/run-factory-webhooks-http-oracle.sh` | theirs |
| `rust/parity/run-harness-session-create-oracle.sh` | modify/delete → kept theirs (harness addition; referenced by `record-session-create.mjs`) |
| `rust/parity/source-control-sessions-fixtures.sql` | modify/delete → kept theirs (referenced by `replay-factory-source-control.sh`) |

Remaining both-sides files (65 total changed on both sides): the rest were rerere-auto-resolved from prior-land resolutions and verified against the live index — 44 staged == harness side (harness runner-infra logic), `rust/factory-live-sessions/src/live_sessions.rs` == ours (harness-side delta comment-only), identical-on-both-sides files auto-merged. Harness-only additions (e.g. `mastra-pg/src/thread_session_store.rs`, `mastra-sessions/src/session_recovery.rs`, `mastra-sessions/src/suspended_runs.rs`, parity `factory-mastra-api-tool-approval*`) merged in.

## Touched crates and gate 4

Second-merge crates (6): `rust/app`, `rust/factory-live-sessions`, `rust/mastra-memory`, `rust/mastra-pg`, `rust/mastra-sessions`, `rust/parity/fake-provider`.
First-merge-only crates (5), re-verified on the combined tip for completeness: `rust/factory-board-engine`, `rust/factory-boards`, `rust/factory-feed`, `rust/factory-reconcile-attach`, `rust/factory-turn`.

Per-crate `cargo clippy --manifest-path rust/<crate>/Cargo.toml --all-targets -- -D warnings` + `cargo test --locked`:

| Crate | clippy | tests |
|-------|--------|-------|
| app | 0 | 365 passed |
| factory-live-sessions | 0 | passed |
| mastra-memory | 0 | 9 passed |
| mastra-pg | 0 | unit passed; om_lifecycle lab 12/12 (disposable PG, SCARLETT_REPLAY_PG_PORT=54347) |
| mastra-sessions | 0 | 17 passed |
| parity/fake-provider | 0 | passed (0 tests, bin crate) |
| factory-board-engine | 0 | exit 0 (0 unit tests in default cargo-test targets; replay coverage via parity harness) |
| factory-boards | 0 | exit 0 (0 unit tests in default cargo-test targets; replay coverage via parity harness) |
| factory-feed | 0 | exit 0 (0 unit tests in default cargo-test targets; replay coverage via parity harness) |
| factory-reconcile-attach | 0 | exit 0 (0 unit tests in default cargo-test targets; replay coverage via parity harness) |
| factory-turn | 0 | exit 0 (0 unit tests in default cargo-test targets; replay coverage via parity harness) |

## Gates 1–3 on the combined tip (all re-run after merge-2 resolution)

1. `cargo build --offline --locked --manifest-path rust/app/Cargo.toml` → OK
2. `PATH=<mise node 26.15.0> rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` → 20/20 passed, 289/289 recorded cases (50 fresh + 50 perturbed); `rust/audit.jsonl` appended and staged
3. `SCARLETT_REPLAY_PG_PORT=54347 bash rust/parity/run-rust-anything-app-replay.sh --build "$CARGO_TARGET_DIR/debug/dev" --port 43119 --ui-dist "$PWD/node_modules/mastra/dist/factory" --timeout 120` → 138/138, fallback 0

## Fixes required

- `rust/parity/fake-provider/src/main.rs`: cd95 added a crate-level `[lints]` deny of unwrap/expect/panic without cleaning the pre-existing sites. Cleaned 10 sites: `to_string(k).unwrap_or_default()` ×2, `other.to_string()`, `as_str().unwrap_or_default().to_string()`, `json_response`/`sse_response` serialize `.unwrap_or_else(|_| Response::new(...))` fallbacks, `script.lock().unwrap_or_else(|e| e.into_inner())`, script-load chain `.and_then(...)` + `ok()?`, `main` → `Result<(), Box<dyn Error>>` with `?` + `Ok(())`. fmt clean, clippy 0, test 0.

## Known pre-existing reds (ignored per contract)

- `check-source-languages` offenders
- mastra-contracts `include_str!` parity fixtures
- unsafe-check SAFETY comments in `review-approval-rs/src/lib.rs` (restored on main)