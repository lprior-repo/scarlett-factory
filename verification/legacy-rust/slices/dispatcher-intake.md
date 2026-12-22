# Slice: dispatcher claim/lease + wake scheduling (#8), decision lifecycle (#9), intake catalog

- Implementation commit: `8852404e` (slice #8, native dispatcher crate)
- Parent and stack base: `463a87fb` (local main)
- Worktree: `/home/lewis/src/isoloated/gap-dispatcher-intake`, branch `gap/dispatcher-intake`
- Owner: rust-3090 (GapIntakeDispatcher)
- Gap: the original Factory decision dispatcher (`rules/dispatcher.js`) claims work through PostgreSQL leases, wakes on a bounded schedule, coalesces redundant wakes, and recovers expired leases after a kill or restart. The decision lifecycle (approve/dismiss/retry) is linked to that dispatch, and the intake catalog serves source/item lookups. This slice ports the dispatcher runtime natively and records the verified native state of the decision lifecycle and the intake catalog.

## Change

### Slice #8 — native dispatcher (claim/lease + wake scheduling)

New standalone crate `rust/factory-dispatcher` (not a `rust/app` dependency; the scheduling primitives it drives already live in `scarlett-pg`). It ports `FactoryDecisionDispatcher` from `rules/dispatcher.js`:

- `Dispatcher::new(owner, pool)` owns the lease identity, the live slot counters, and the loop state. `start`/`stop` control the loop; `wake` enqueues a wake and coalesces redundant ones while idle; `finish_cycle` drains it.
- `run_cycle(now)` runs one claim/settle cycle against the tested PostgreSQL primitives (`scarlett_pg::factory_dispatch_cycle`, `scarlett_pg::factory_dispatch_leases`) and the wake state machine (`scarlett_contracts::factory_dispatch_wake::DispatchLoop`).
- Lease accounting: a claim takes `FOR UPDATE SKIP LOCKED` rows where `(pending/retry AND available_at <= now) OR (leased AND lease_expires_at <= now)`, so expired-lease recovery is a claim predicate rather than a background sweeper. Settles are fenced on `status = 'leased' AND lease_owner = $owner`, so a worker that lost its lease cannot settle.
- Bounded polling: `next_delay_ms(now, busy, reconcile_due)` returns the next poll delay; `cycle_lease(now)` spans the `LEASE_MS` window. `DEFAULT_MAX_IN_FLIGHT = 10`, matching the original `MAX_IN_FLIGHT`.

### Slice #9 — decision lifecycle (approve/dismiss/retry)

No new code: the decision routes are already native in the base. `rust/parity/factory-router.rs` (1316-1328) wires approve/dismiss/retry to `factory_decision_actions::handle` with `Action::Approve/Dismiss/Retry`. `rust/parity/factory-decision-actions.rs` (282 lines) records the consent audit (`record_consent`), arms the card (`arm_card`, `autonomy_armed_at`), cleans up attention receipts (`DELETE factory_attention_receipts`), and rolls back atomically. `decisions_or_original` (552) and `run_queue_or_original` (586) keep their intentional fallbacks: the proxy answers only non-GET, non-loopback, `NeedsMigration`, or `Err` paths. The automation ingress and runs modules (`factory-automation-ingress.rs`, `factory-automation-runs.rs`) carry no proxy, `unimplemented`, or `todo` references. This slice verifies the lifecycle against the existing parity fixtures.

### Intake catalog

`rust/parity/factory-intake-catalog.rs` keeps its HEAD structure. All nine `proxy` references are intentional: defensive error/`None` fallbacks on the config/bindings init-fail and `Err`/`None` paths (L37/50/53/61/65/68), deliberate fake-provider delegation for sources/items under `SCARLETT_PARITY_INTAKE_FAKE_PROVIDER=yes` (L120/131), and the catch-all (L136). The main branches are native: label-routes 410, config/bindings GET, mutations, 401 unauthorized, and empty sources/items.

## Verified evidence (2026-12-10)

- Unit gate: `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` — 20/20 checks, 289/289 recorded behavior cases, 50 fresh + 50 perturbed held-out inputs matched (audit `2026-12-10T21:26:59Z`). Node 26.15.0 strips the original `.ts` natively; an earlier `node@20.20.2` invocation failed held-out with `ERR_UNKNOWN_FILE_EXTENSION` because Node 20 cannot load `.ts`.
- Native app replay: `rust/parity/run-rust-anything-app-replay.sh --build $CARGO_TARGET_DIR/release/dev --ui-dist $HOME/src/scarlett-port-lab/gap-config-providers-ui/dist --port 4312 --timeout 120` (disposable PG `55482`) — 134/134 cases, 0 skipped, 0 failures, fallback rate 0.0. `web-public/index.html` is a placeholder with an uppercase doctype, so the run uses the `gap-config-providers-ui` distribution (lowercase doctype, matches the recorded body).
- Dispatcher runtime: `cargo test --manifest-path rust/factory-dispatcher/Cargo.toml -- --include-ignored` — 8/8 pass. Pure: `dispatcher_starts_with_no_slots`, `cycle_lease_spans_the_lease_window`, `wake_before_start_is_ignored`, `wake_while_idle_starts_a_cycle_and_coalesces`. PostgreSQL-gated: `two_workers_race_one_ready_queue_produces_exactly_one_lease`, `wake_while_idle_is_not_lost`, `kill_restart_recovers_expired_lease`, `full_slots_block_claims_until_a_slot_is_released`. `clippy --all-targets -- -D warnings` clean.
- Decision replays: `cargo test --manifest-path rust/factory-decisions/Cargo.toml` — 14 pass (2 lib, 5 automation, 2 consent, 4 decision, 1 public-failure), covering approve/dismiss/retry, stale/overtaken cards, and typed failures against the recorded fixtures. `cargo test --manifest-path rust/scarlett-pg/Cargo.toml --test factory_dispatch_settle_replay` — `dispatch_decision_replays_js_capture` passes, replaying the JS capture's SQL effects.
- App: `cargo test --manifest-path rust/app/Cargo.toml` — 317 pass, 0 fail, 19 ignored. `cargo clippy --all-targets --manifest-path rust/app/Cargo.toml -- -D warnings` clean.

## Review

Independent code review and test review are the next steps in the delivery order; this slice implements only and does not self-approve its own code or tests.

## Known boundaries

- `rust/factory-dispatcher` is a standalone crate and not yet a `rust/app` dependency; the claim/settle primitives it drives live in `scarlett-pg` and are the native wiring. Wiring the coordinator into a host is a follow-up.
- The decision lifecycle and intake catalog were already native in the base; this slice records and verifies that state rather than changing it.
- The app replay's `factory-ui` case depends on `--ui-dist`; the placeholder `web-public` distribution does not match the recorded body.