# Land Report — land/provider-h

Worktree: `~/src/isoloated/provider-h` (branch `land/provider-h-gated`). Not pushed; main checkout index untouched.

## Merge commits
| # | Merge | SHA | Parents |
|---|-------|-----|---------|
| 1 | `origin/land/provider-h` (5a2fbb71) onto 171e6ba2 | `11d7c913` | 171e6ba2, 5a2fbb71 |
| 2 | `land/harness` (cd95c65c) onto 11d7c913 | `9651bd98` | 11d7c913, cd95c65c |

## Merge #2 — conflict resolution
Root cause of most conflicts: recursive merge base = merge(171e6ba2, snap/l5-gate 916676ba), and the snap is a provider-h snapshot. Harness true delta (171e6ba2→cd95c65c) touched only: app/Cargo.toml, fake-provider/Cargo.toml, run-all-replays.sh infra, units.rs (tool_approval/sessions mods + RawTarget/raw_uri), mastra-pg/mastra-sessions new files, replay scripts. All other app-side "theirs" content was snap contamination → ours (provider-h) kept per policy (logic→branch; harness true delta zero there).

| File | Resolution |
|------|-----------|
| rust/app/Cargo.toml | Union: kept both `[features] native-only` and tower/url deps (deduped) |
| rust/parity/fake-provider/Cargo.toml | Union: kept `[lints]` |
| rust/app/src/main.rs | Ours (launch_root + session_runtime wiring; harness true delta 0) |
| rust/app/src/original.rs | Ours (launch_root imports; harness 0) |
| rust/app/src/launch_root.rs | Ours (provider-h extraction; harness 0) |
| rust/app/src/session_runtime/{live,mod,registry,send_message,state}.rs | Ours (provider-h; harness 0) |
| rust/factory-live-sessions/src/live_runs.rs | Ours (provider-h finish_run_if/Reservation/generation; harness 0) |
| rust/parity/fake-provider/src/main.rs | Ours (+95 provider-h; harness 0) |
| rust/parity/run-factory-webhook-ingress-comparison.sh | Ours (stripped+mode-restored in merge #1) |
| rust/parity/factory-router.rs | Union: ours head_body/audit/tool_approval routes + harness source-control-sessions GET `_or_original`; re-added ours `source_control_connection_create` handler + POST route; `factory_web_not_found::handle` → `factory_route_registry::fallback` (ours merge #1 deletion) |
| rust/parity/factory-units.rs | Kept ours hunk (restore_raw_uri/whatwg_path/route_on_hono_path); re-added ours connection-create mod; re-added harness `mod factory_mastra_api_tool_approval` (missing from provider-h units; router refs it) |
| rust/parity/factory-web-not-found.rs | Deleted (ours merge #1) |
| rust/parity/run-all-replays.sh | Theirs infra wholesale (mapfile git-ls-files auto-discovery, free-ports, reflink, disposable-DB) + re-added ours `replay-provider-keys.sh` run_case branch |
| rust/app/Cargo.lock | Union; `--locked` valid |
| mastra-pg/src/thread_session_store.rs, mastra-sessions/src/{session_recovery,suspended_runs}.rs, parity/factory-mastra-api-tool-approval.{rs,jsonl} | Theirs (harness additions; kept) |

### Merge #1 residue fixed during merge #2 gates
- **E0061 arity**: merge #1 kept main-lineage 5-arg `copy_legacy_card*` API in split-migration while decision-list (provider-h) called 4-arg. Provider-h refactored the whole API to 4-arg (+`copy_legacy_card_owned`). Harness touched none of these .rs files → restored provider-h (5a2fbb71): `factory-work-item-split-migration.rs` + all 12 importers (automation-runs, decision-list, legacy-commit, legacy-work-items, manual-run-start, session-repository, units, create-store, patch-store, split-pass, transition, working-pr).
- **Dead code warnings**: `ArrivalBoard.working_roles` (never read) + `require_seeded_work_board` (never used) — main-lineage defs whose consumers provider-h's rewrite removed. Harness untouched → restored provider-h versions of factory-intake-order-compare.rs, factory-intake-board-compile.rs, factory-intake-registry.rs, factory-metrics-storage.rs → 0 warnings.

## Merge #1 summary
Merged origin/land/provider-h (5a2fbb71) onto 171e6ba2. Conflicts: launch_root/session_runtime extraction kept (ours/branch), head_body router fallback kept (ours), web-not-found deleted (ours), connection-create standalone handler kept (ours), strip+mode+fmt applied. Evidence commit subject records 289/289 held-out gate (seed 20261205).

## Touched crates (merge #2, vs 11d7c913)
`rust/app`, `rust/factory-live-sessions` (Cargo.lock), `rust/mastra-memory` (Cargo.toml), `rust/mastra-pg`, `rust/mastra-sessions`

## Gates (CARGO_HOME=/cache/cargo-shared, CARGO_TARGET_DIR=~/src/isoloated/provider-h/target)
1. `cargo build --offline --locked --manifest-path rust/app/Cargo.toml` → **RC=0, 0 warnings** (after cluster+dead-code fixes)
2. rust-anything gate `rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` → **20/20 passed** (audit.jsonl appended + committed; crate untouched by cluster restores, so result holds on final tip)
3. `SCARLETT_REPLAY_PG_PORT=54391 bash rust/parity/run-rust-anything-app-replay.sh --build $CARGO_TARGET_DIR/debug/dev --port 54392 --ui-dist $PWD/node_modules/mastra/dist/factory --timeout 120` → **138/138 passed, fallback rate 0.0, 0 skipped, 0 failures**
4. Per touched crate `cargo clippy --all-targets -- -D warnings` + `cargo test --locked` → **all RC=0**:

| crate | clippy | tests |
|-------|--------|-------|
| rust/app | RC=0 | 0 failed (30+370/35 ign+20+0) |
| rust/factory-live-sessions | RC=0 | 0 failed (15+3+1+1+1+1) |
| rust/mastra-memory | RC=0 | 0 failed (33+6+1+2+1+4) |
| rust/mastra-pg | RC=0 | 0 failed (16+6 passed, PG-ignored skipped) |
| rust/mastra-sessions | RC=0 | 0 failed (12+1+1+3+1+12) |

Known pre-existing reds ignored: check-source-languages offenders; mastra-contracts include_str! parity fixtures.

## Fixes made beyond conflict resolution
- Restored provider-h split-migration API cluster (14 files) — merge #1 had kept main-lineage API against provider-h callers.
- Restored provider-h intake-order/metrics 4 files — killed 2 dead-code warnings.
- Re-added harness `factory_mastra_api_tool_approval` mod to units.rs.
- Re-added `replay-provider-keys.sh` branch to harness run-all-replays.sh run_case.
- `target/` added to worktree git-dir info/exclude (build artifacts).