# LAND-REPORT — land/rig-streaming (+ land/harness re-merge)

Worktree: `~/src/isoloated/rig-streaming`, branch `land/rig-streaming-gated`.
Base at dispatch: `171e6ba2` (origin/main). Not pushed; main checkout untouched.

## Merge commits (smallest-first, both verified 2 parents)

| # | sha | merged | parents |
|---|-----|--------|---------|
| 1 | `4d11260a` | `origin/land/rig-streaming` (fe755982) into 171e6ba2 | 171e6ba2 + fe755982 |
| 2 | `3effa377` | `cd95c65c` (land/harness, landed on main mid-land) into 4d11260a | 4d11260a + cd95c65c |

## Merge #1 conflicts (11 files)

| File | Resolution |
|------|------------|
| rust/factory-turn/src/reply_source.rs, responses_stream.rs | main stripped comments; branch added logic → **ours** |
| rust/mastra-harness/src/{provider,run,stream}.rs | same class → **ours** (run.rs rerere hit verified via `:2`/`:3` diff) |
| rust/mastra-pg/src/lib.rs | ours (no branch hunk) |
| rust/mastra-pg/src/workflow_legacy_snapshot.rs | ours |
| rust/parity/run-{factory-reply-voice-http-oracle,mastra-contracts-om-oracle}.sh | ours |
| rust/parity/run-factory-status-voice-http-oracle.sh | ours |
| scripts/{check-rust-source-languages,mastra-contract-replay}.sh | ours |

Gate run on tip #1: build ✓, review-approval 20/20 (289/289, seed 20261205), replay 86/86 fallback 0, per-crate clippy `-D warnings` + tests green.

## Merge #2 conflicts (6 files)

| File | Resolution |
|------|------------|
| rust/factory-turn/src/{reply_source,responses_stream}.rs | theirs == 171e6ba2 (harness did not touch; 3-way confirmed) → **ours** |
| rust/mastra-harness/src/{provider,run,stream}.rs | same → **ours**; `run.rs` rerere recorded a broken mashup → restored `:2` |
| rust/parity/run-factory-status-voice-http-oracle.sh | **union**: ours' `SCARLETT_PARITY_PG_PORT` block + theirs' `SCARLETT_PARITY_DB` block + theirs' `pg_ctl status` guards; bwrap `TMPDIR`/`setenv` lines auto-merged |
| rust/mastra-pg/src/om/messages.rs | auto-merge took cd95c65c's OLD `text_row` (virtual base 4995e5ab lineage carried the NEW signature; cd95c65c reverted it) → **restored ours** (`stream.rs` 7-arg caller requires new sig) |

Also: `context_notes.txt` deleted (harness deletion, ours unchanged — delete accepted).

## Fixes made during land (root causes)

1. **`~/src/scarlett-port-lab/main-gate/strip-comments.sh`**: added `rust`→`rs`, `shell`→`sh` lang aliases. `--lang rust` silently fell through to the awk (no raw-string handling), truncating `r#"..."#` lines containing `//` (6 parity `.rs` files + 12 others). Re-stripped all 18 merge-touched `.rs` with `--lang rs`; parity files re-parse under edition 2024.
2. **`.gitignore`**: added `/target/` (CARGO_TARGET_DIR pollution from gates).
3. **rerere broken resolution** for `run.rs` (mashup of both sides) → restored `:2`.
4. `cargo fmt` clean across all 7 touched crates (fmt run AFTER stripping).

## Touched crates (merge #2): factory-turn, mastra-harness, mastra-pg, mastra-sessions, factory-live-sessions, factory-live-transcript-sink, mastra-contracts (src + tests + fixtures + scripts).

## Gates on combined tip (3effa377 tree)

Env: `CARGO_HOME=/cache/cargo-shared`, `CARGO_TARGET_DIR=~/src/isoloated/rig-streaming/target`.

1. **Build**: `cargo build --offline --locked --manifest-path rust/app/Cargo.toml` → ✓ (2m43s).
2. **Unit gate**: rust-anything gate review-approval-rs `--held-out-cases 50 --held-out-seed 20261205` → **20/20 passed, cases 289/289 matched** (rust/audit.jsonl staged in commit).
3. **Replay**: `SCARLETT_REPLAY_PG_PORT=20101 bash rust/parity/run-rust-anything-app-replay.sh --build $CARGO_TARGET_DIR/debug/dev --port 20102 --ui-dist $PWD/node_modules/mastra/dist/factory --timeout 120` → **EXIT=0, 138/138 passed, fallback rate 0.0** (log `/tmp/replay-full.log`).
4. **Per-crate** `cargo clippy --all-targets -- -D warnings` + `cargo test --locked`:
   - factory-turn: clippy ✓; tests ✓ full suite (needs `SCARLETT_CARGO`/`SCARLETT_RUSTC` = `rustup which --toolchain 1.97.1 cargo|rustc`; sandbox_runner_cancel passes with both — env prereq, test file identical to cd95c65c).
   - mastra-harness: clippy ✓; tests ✓ (1/1).
   - mastra-pg: clippy ✓; tests ✓ — om_lifecycle 12/12 + thread_store 6/6 with lab env (`SCARLETT_PARITY_PG_PORT=54339`, `SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes`, `SCARLETT_PG_WORKFLOW_TEST_URL=postgres://factory@127.0.0.1:54339/scarlett_pg_workflow_test`, disposable lab initdb'd on 54339); remaining suites ok/ignored. Canonical ignored-subset runner: `~/src/scarlett-port-lab/L7-catalog-lab/check-workflow-pg.sh`.
   - mastra-sessions: clippy ✓; tests ✓ (17/17).
   - factory-live-sessions: clippy ✓; tests ✓ (2/2).

## Known pre-existing reds (contract list, not merge-caused)

- check-source-languages offenders; mastra-contracts `include_str!` parity fixtures; unsafe-check SAFETY comments (restored on main).
- Lab-env test prereqs (om_lifecycle, thread_store, sandbox_runner_cancel) fail under bare `cargo test` without SCARLETT_CARGO/SCARLETT_RUSTC/lab env — identical on cd95c65c; green with env as above.