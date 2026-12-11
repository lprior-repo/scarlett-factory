# LAND REPORT — land/studio-dyntools-gated

- Repo: `/home/lewis/src/Scarlett`
- Worktree: `~/src/isoloated/studio-dyntools` (branch `land/studio-dyntools-gated`)
- Base at dispatch: `origin/main` = `171e6ba2` (work-items landing)
- **Not pushed. Main checkout index untouched.**

## Merge commits (both on this worktree)

| | sha | subject | parents |
|---|-----|---------|---------|
| M1 | `aa2929ceb087180985516088be55a3897c552b28` | Merge land/studio-dyntools: studio SPA and dynamic tools parity | `171e6ba2`, `fb4d003f` |
| M2 | `6266d668d711a25a79f33130f3bfc04c84d3eaa5` | Merge land/harness: harness recorder, session recovery and suspended-run parity | `aa2929ce`, `cd95c65c` |

Combined tip = **`6266d668`** (two parents verified). M2 merge-base = `171e6ba2`.

## M2 conflict resolution (`git merge --no-ff --no-commit origin/land/harness`)

Policy: formatting-only → ours (main); new logic/behavior/visibility → theirs; comment-only delete-vs-add → ours; uncertain → ours; shared files get a true 3-way read.

`git merge-tree` reports **29 content/modify-delete conflicts**; the rest of the ~170-file overlap auto-merged. Net delta vs M1 = **17 files, +468/−208**.

### Net delta vs M1 (authoritative, `git diff --name-status aa2929ce 6266d668`)

```
D  context_notes.txt
M  rust/audit.jsonl
M  rust/parity/factory-mastra-api-agent-controller-inputs.jsonl
M  rust/parity/factory-router.rs
M  rust/parity/factory-source-control-settings-write-route.rs
M  rust/parity/factory-units.rs
A  rust/parity/factory-web-not-found.rs
M  rust/parity/replay-gitlab-project-identities.sh
M  rust/parity/run-all-replays.sh
M  rust/parity/run-factory-intake-catalog-http-oracle.sh
M  rust/parity/run-factory-mastra-api-agents-http-oracle.sh
M  rust/parity/run-factory-mastra-api-gate-http-oracle.sh
M  rust/parity/run-factory-mastra-api-observability-http-oracle.sh
M  rust/parity/run-factory-mastra-api-vector-http-oracle.sh
M  rust/parity/run-factory-unknown-route-http-oracle.sh
M  rust/parity/run-factory-webhooks-http-oracle.sh
M  rust/parity/rust-anything-gate-status.md
```

### Resolution per conflict (29)

**Kept ours (M1) — 17 files, equal to M1, no net delta:**
- modify/delete (6): `app/src/launch_root.rs`, `app/src/session_runtime/{live,mod,registry,send_message,state}.rs` — M1 split the session runtime into these modules; cd95 (older lineage) lacks the split → kept M1.
- content (11): `app/Cargo.toml` (cd95 deps are a strict subset of M1 — `native-only` identical, `tower`/`url` ⊆ M1's `hyper`/`hyper-util` → no loss), `app/src/lib.rs`, `app/src/main.rs`, `app/src/original.rs`, `factory-live-sessions/src/live_runs.rs`, `factory-turn/src/responses_stream.rs`, `parity/factory-spa.rs` (ours' empty-stream HEAD body; theirs' identical regions auto-merged), `parity/fake-provider/src/main.rs`, `parity/replay-factory-work-item-source.sh`, `parity/replay-factory-work-item-starters.sh` (harness hardcodes port 4128, branched pre-work-items; M1 has `port=` + disposable DB), `parity/replay-resting-transitions.sh`.

**Kept cd95 content — 12 files (the net-delta set):**
- modify/delete (1): `parity/factory-web-not-found.rs` — deleted in M1, modified in cd95 → **restored cd95 (209 lines)**; required by `factory-units.rs`'s `#[path] mod factory_web_not_found`.
- three-way (1): `parity/factory-units.rs` — kept M1 body **plus** cd95's `#[path="factory-web-not-found.rs"] mod factory_web_not_found;`.
- wholesale/combined cd95 (10): `parity/factory-mastra-api-agent-controller-inputs.jsonl` (+3 cases), `parity/replay-gitlab-project-identities.sh`, `parity/run-all-replays.sh`, and 7× `run-factory-*-oracle.sh` (intake-catalog, mastra-api-agents, mastra-api-gate, mastra-api-observability, mastra-api-vector, unknown-route, webhooks).

Working-notes classification recorded these 12 as 3 wholesale-theirs + 9 three-way-combined; the authoritative outcome is the net-delta set above.

### Manual auto-merge corrections (auto-merged but wrong — fixed by hand)

- `rust/parity/factory-router.rs`: **both** sides added the same tool-approval route sets (M1 +34 / cd95 +32); auto-merge duplicated them → axum `any()` duplicate-path **panic** (surfaced at G3). Fixed by dedup — kept cd95 Set B; `factory-router.rs` now == cd95. Verified: every `.route("…")` path appears exactly once (`uniq -d` empty).
- `rust/parity/factory-source-control-settings-write-route.rs`: M1 had dropped the `original` param + proxy that cd95's router calls → **restored cd95 handler** to match the router.

### Gate/audit artifacts in the net delta

- `rust/audit.jsonl`: union/dedup (base 50 / M1 59 / cd95 55), plus G2 re-run appends.
- `rust/parity/rust-anything-gate-status.md`: cd95.
- `context_notes.txt`: **deleted** (a harness scratch file cd95 committed at repo root).

### Post-resolution normalization (all verified no-ops)

- `strip-comments.sh --lang <rust|sh|sql>` over 157 merge-touched sources: idempotent, 0 content change.
- `.sh` exec-bit (100755) restore: 0 change.
- `cargo fmt` over the 6 touched crate dirs: clean.

## Touched crates (7)

`app`, `mastra-pg`, `mastra-sessions`, `factory-live-sessions`, `mastra-memory`, `factory-turn`, `parity/fake-provider`.
(`app` compiles `parity/factory-units.rs` as `mod units` via `#[path]`, so its G4 covers the M2 units change.)

## Gates — re-run fresh on combined tip `6266d668`

Env: `CARGO_HOME=/cache/cargo-shared`, `CARGO_TARGET_DIR=~/src/isoloated/studio-dyntools/target`.

1. **G1 build** — `cargo build --offline --locked --manifest-path rust/app/Cargo.toml` → **exit 0** (dev binary).
2. **G2 unit gate** — `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` → **20/20 checks, 289/289 cases, exit 0**; appends `rust/audit.jsonl` (staged).
3. **G3 replay** — `SCARLETT_REPLAY_PG_PORT=45100 bash rust/parity/run-rust-anything-app-replay.sh --build "$CARGO_TARGET_DIR/debug/dev" --port 45101 --ui-dist "$PWD/node_modules/mastra/dist/factory" --timeout 120` → **138/138 cases pass, fallback 0, exit 0**.
4. **G4 per-crate** — for each of the 7 crates: `cargo clippy --manifest-path rust/<crate>/Cargo.toml --all-targets -- -D warnings` and `cargo test --manifest-path rust/<crate>/Cargo.toml --locked` → **all exit 0/0**.
   - app: 369 tests pass. mastra-pg, mastra-sessions, factory-live-sessions, mastra-memory: all pass. factory-turn: all pass incl. `sandbox_runner_cancel` (ran with `SCARLETT_CARGO`/`SCARLETT_RUSTC` = 1.97.1 rustup bins). parity/fake-provider: lib-only, 0 tests, clippy clean.

## Fixes required during land

1. `factory-router.rs` duplicate tool-approval routes deduped (root cause of the G3 replay panic).
2. `factory-source-control-settings-write-route.rs` handler restored to cd95 (match cd95 router signature).
3. `factory-web-not-found.rs` restored (satisfies `factory-units.rs` module declaration).

## Known pre-existing reds (ignored per contract)

check-source-languages offenders; mastra-contracts `include_str!` parity fixtures; unsafe-check SAFETY comments; app clippy's two old-main items (dead `items_without_provider_reads` in factory-intake-catalog.rs, 8-arg `run_target` in factory-session-repository.rs).
