# Land Report — workflows-misc

Branch: `land/workflows-misc-gated`
Worktree: `~/src/isoloated/workflows-misc`
Base at dispatch: `origin/main = 171e6ba2` (#1 work-items already on main; harness later landed as `cd95c65c`).

## Merge commits (both reported per parent request)

| # | SHA | Merges | Parents | UU | Subject |
|---|-----|--------|---------|----|---------|
| 1 | `5e07129b` | `origin/land/workflows-misc` | `171e6ba2` + `50eb120d` | 44 | workflows-misc native port (intake, boards, metrics, gitlab, manual-run) |
| 2 | `4ccfcc28` | `cd95c65c` (origin/main = land/harness) | `5e07129b` + `cd95c65c` | 10 | harness recorder, session recovery, suspended-run parity |

Merge #2 amended to fold in the gate fixes + `rust/audit.jsonl`; two-parent structure verified (`git cat-file -p HEAD` → 2 parents). Gates 1–4 re-run on the combined tip after the harness merge and the amend. Not pushed; `/home/lewis/src/Scarlett` index untouched.

## Conflict resolution

Policy: formatting-only → ours (main); new logic/behavior/visibility → theirs; comment-only delete-vs-add → ours; uncertain → skip hunk keep ours; true 3-way read (`git show base/ours/theirs`) for files touched by both sides; rerere hits verified with `git diff :2:f f` / `:3:f f`. After resolution: `strip-comments.sh` on every merge-touched source (lang by extension), exec bit restored for `.sh` that were 100755, `cargo fmt` per touched crate.

### Merge #1 — 44 UU

Clusters (as recorded in the merge commit message):
- **registry/roles** (`factory-intake-board-compile.rs`, `factory-intake-order-compare.rs`, `factory-intake-registry.rs`, `factory-boards/src/registry.rs`): keep BOTH `working_roles` (main) and `roles`/`completed_phase`/`phase_roles` (branch).
- **decision-list** (`factory-decision-list.rs`): union imports; keep `stored_work_board_ready` (main) + branch `registry_snapshot` refactor.
- **split-migration** (`factory-work-item-split-migration.rs`, `factory-work-item-split-pass.rs`, call sites in `factory-manual-run-start.rs`, `factory-manual-run-preflight.rs`): union SQL consts (main project-scoped `LEGACY_CARD_SQL` + branch `LEGACY_PROJECT_CARDS_SQL`); keep branch `copy_legacy_cards_owned`; re-scope main 5-arg `copy_legacy_card_on` call sites.
- **metrics-storage** (`factory-metrics-storage.rs`, `factory-metrics-route.rs`): branch `board_outcome` replaces main `work_outcome`; keep `require_seeded_work_board`/`other_boards_allowed`.
- **model-catalog** (`factory-model-catalog.rs`, `factory-model-credential-readiness.rs`, `factory-model-credential-reads.rs`, `factory-tenant-model-fallback.rs`): branch drops `provider_inventory` (now provider-listing); merged router uses `models_route`/`provider_listing`.
- **units** (`factory-units.rs`): branch mod list (`cfg(test)` off, +tenant-credentials); main `RawTarget`/`tool_approval` arrive via harness merge.
- **api-agents/audit-read/task-store/platform-connect** (`factory-mastra-api-agents.rs`, `factory-audit-read.rs`, `factory-mastra-task-store.rs`, `factory-platform-connect.rs`): identical rustfmt or `pub(super)` convergence → ours.
- **loopback-config** (`factory-gitlab-loopback-config.rs`): modify/delete, branch-deleted with zero consumers → `git rm`.
- Remaining UU (factory-board-engine src/tests, `js.rs` fixtures, mastra-contracts, gitlab, board-create/shape, mastra-api-scores, webhooks, github): new logic → theirs, formatting → ours, comment-only → ours; then strip+chmod+fmt.

Full UU list (44):
```
rust/parity/factory-gitlab-loopback-config.rs   (modify/delete → git rm)
rust/factory-board-engine/src/board.rs
rust/factory-board-engine/src/card_facts.rs
rust/factory-board-engine/src/factory_contract.rs
rust/factory-board-engine/src/intake_routes.rs
rust/factory-board-engine/tests/card_facts_replay.rs
rust/factory-boards/src/registry.rs
rust/factory-boards/tests/board_replay.rs
rust/factory-github/src/js.rs
rust/factory-processors/src/js.rs
rust/mastra-contracts/src/gateway_catalog.rs
rust/mastra-contracts/src/js_json.rs
rust/mastra-contracts/src/provider_registry.rs
rust/parity/factory-audit-read.rs
rust/parity/factory-board-create.rs
rust/parity/factory-board-shape-issues.rs
rust/parity/factory-decision-list.rs
rust/parity/factory-gitlab-project-identity-store.rs
rust/parity/factory-gitlab-projects.rs
rust/parity/factory-gitlab.rs
rust/parity/factory-intake-board-compile.rs
rust/parity/factory-intake-order-compare.rs
rust/parity/factory-intake-order-routes.rs
rust/parity/factory-intake-registry.rs
rust/parity/factory-intake-test-item.rs
rust/parity/factory-manual-run-preflight.rs
rust/parity/factory-manual-run-start.rs
rust/parity/factory-mastra-api-agents.rs
rust/parity/factory-mastra-api-scores.rs
rust/parity/factory-mastra-task-store.rs
rust/parity/factory-metrics-route.rs
rust/parity/factory-metrics-storage.rs
rust/parity/factory-model-catalog.rs
rust/parity/factory-model-credential-readiness.rs
rust/parity/factory-model-credential-reads.rs
rust/parity/factory-platform-connect.rs
rust/parity/factory-tenant-model-fallback.rs
rust/parity/factory-units.rs
rust/parity/factory-webhooks.rs
rust/parity/factory-work-item-split-migration.rs
rust/parity/factory-work-item-split-pass.rs
rust/parity/github-api-fixture.py
rust/parity/github-collaborator.rs
rust/parity/run-factory-webhook-ingress-comparison.sh
```

### Merge #2 — 10 UU

- `rust/app/src/session_runtime/{live,mod,registry,send_message,state}.rs`: modify/delete (harness `cd95c65c` deleted; workflows-misc modified + wired by `lib.rs`/`main.rs`, absent in harness lineage) → **keep ours**.
- `rust/app/src/lib.rs`: keep ours (workflows-misc live-module wiring).
- `rust/parity/fake-provider/src/main.rs`: rustfmt-only hunks → **ours** (harness untouched vs base).
- `rust/parity/record-gitlab-issue-read.sh`, `rust/parity/record-gitlab-subscriptions.sh`: harness version (`wait_ready` + `SCARLETT_PARITY_DB` override); stale rerere blend rejected.
- `rust/parity/run-all-replays.sh`: union — our `oauth-start`/`oauth-poll` arms + harness `factory-source-control` arm; harness `wait_ready`/`SCARLETT_PARITY_DB` infra + our `attempt<600` both present.

Full UU list (10):
```
rust/app/src/session_runtime/live.rs            (modify/delete → keep ours)
rust/app/src/session_runtime/mod.rs             (modify/delete → keep ours)
rust/app/src/session_runtime/registry.rs        (modify/delete → keep ours)
rust/app/src/session_runtime/send_message.rs    (modify/delete → keep ours)
rust/app/src/session_runtime/state.rs           (modify/delete → keep ours)
rust/app/src/lib.rs                             (keep ours)
rust/parity/fake-provider/src/main.rs           (rustfmt-only → ours)
rust/parity/record-gitlab-issue-read.sh         (harness version)
rust/parity/record-gitlab-subscriptions.sh      (harness version)
rust/parity/run-all-replays.sh                  (union)
```

## Touched crates (12)

`factory-processors`, `mastra-contracts`, `factory-board-engine`, `app`, `factory-boards`, `factory-gitlab`, `factory-github`, `mastra-pg`, `mastra-sessions`, `factory-live-sessions`, `parity/fake-provider`, `mastra-memory`.

## Gates (re-run on the combined tip / final tree)

All in the worktree with `CARGO_HOME=/cache/cargo-shared` and `CARGO_TARGET_DIR=~/src/isoloated/workflows-misc/target` (own target dir). PG cluster `/tmp/wm-gate4-pg` on port 54339 (role `factory`, superuser+createdb, trust). Gate-4 env: `SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes`, `SCARLETT_PG_WORKFLOW_TEST_URL=postgres://factory@127.0.0.1:54339/scarlett_pg_workflow_test`, `SCARLETT_PARITY_PG_PORT=54339`, `SCARLETT_PARITY_DISPOSABLE_DB=yes`, `DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity`.

1. **build** — `cargo build --offline --locked --manifest-path rust/app/Cargo.toml` → **GREEN** (re-ran on final tip; recompiled rig-memory/rig-agent/factory-turn/factory-turn-pg/factory-rig/mastra-harness/dev; fresh `dev` binary).
2. **unit** — `PATH=<node26> <rust-anything> gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` → **20/20 checks passed**; 289/289 recorded cases match; 50 fresh + 50 perturbed held-out match. Appended `rust/audit.jsonl` (staged).
3. **replay** — `SCARLETT_REPLAY_PG_PORT=55451 bash rust/parity/run-rust-anything-app-replay.sh --build "$CARGO_TARGET_DIR/debug/dev" --port 43119 --ui-dist "$PWD/node_modules/mastra/dist/factory" --timeout 120` → **138/138 pass, skipped 0, failures [], fallback 0, exit 0** (re-ran on final tip against the freshly-built `dev` binary).
4. **per touched crate** clippy `--all-targets -- -D warnings` + test `--locked`:

| crate | clippy `-D warnings` | test `--locked` |
|-------|----------------------|-----------------|
| factory-processors | GREEN | GREEN |
| mastra-contracts | GREEN | GREEN |
| factory-board-engine | GREEN | GREEN |
| app | GREEN | GREEN |
| factory-boards | GREEN | GREEN |
| factory-gitlab | GREEN | GREEN |
| factory-github | GREEN | GREEN |
| mastra-pg | GREEN | GREEN |
| mastra-sessions | GREEN | GREEN |
| factory-live-sessions | GREEN | GREEN |
| parity/fake-provider | GREEN | GREEN |
| mastra-memory | GREEN | GREEN |

## Fixes made (folded into merge #2 via amend)

- `rust/parity/factory-metrics-storage.rs`: added `require_seeded_work_board` helper (gate compile fix).
- `rust/parity/factory-provider-key.rs`: deleted (orphaned by the units mod-list change).
- `rust/parity/factory-router.rs`: removed duplicate route introduced by the union.
- `rust/parity/factory-units.rs`: removed `provider-key` mod + `allow(dead_code)` for the now-optional module.
- `rust/factory-boards/tests/common/mod.rs`: `exit_tool_of` — `expect(...).contains_key` → `map.get` (test `null_rule`; no unwrap/expect per contract).
- `rust/factory-gitlab/src/gitlab_rules/issue_update.rs`: collapsed nested `if` into a `let`-chain (clippy `collapsible_if` under `-D warnings`).
- `rust/parity/fake-provider/src/main.rs`: cleared 29 clippy lints — canonicalise imports (`http::{header,HeaderValue,StatusCode}`), `unwrap_or_default` for poisoned-lock/None, `let`-chains, `Response::new` + `status_mut`/`headers_mut().insert` (drop `expect`), `unwrap_or_else(poisoned.into_inner())`, drop `needless_borrow` `&`, `main` → `Result<(), Box<dyn Error>>` with `?`/`map_err` (no `expect`/`unwrap`).
- `Cargo.lock` re-resolved: `factory-github` (mastra-memory `+regex`), `factory-processors` (transitive crypto/base64 deps).
- `rust/audit.jsonl`: gate-2 evidence staged.

Exec-bit audit: `replay-whole-schema.sh` and `sql/*.sh` are 100644 in base, workflows-misc, AND harness (never executable) → correctly left non-exec; `run-all-replays.sh` resolved to 100755. No stray mode changes. `strip-comments.sh` re-run on the three fixed `.rs` files was a no-op (no comments reintroduced).

## Known pre-existing reds (ignored per contract)

`check-source-languages` offenders; mastra-contracts `include_str!` parity fixtures; unsafe-check SAFETY comments in `review-approval-rs/src/lib.rs` (already restored on main).