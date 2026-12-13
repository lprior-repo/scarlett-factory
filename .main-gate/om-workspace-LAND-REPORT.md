# LAND-REPORT — land/om-workspace

- **Worktree**: `/home/lewis/src/isoloated/om-workspace` (branch `land/om-workspace-gated`)
- **Base**: `171e6ba2` (origin/main at dispatch)
- **Final tip**: `eaa9811796dedde88f524a745ca829141a2ffaaf`
- Not pushed; `/home/lewis/src/Scarlett` index untouched.

## Merge commits (both on `land/om-workspace-gated`)

| # | Merged | Merge commit | Parents |
|---|--------|--------------|---------|
| 1 | `origin/land/om-workspace` (`671ba36e`) | `c369e5671c98721e119ec1ae05568b9b836ffc7f` | `171e6ba2` + `671ba36e` |
| 2 | `cd95c65c` (`land/harness` tip) | `eaa9811796dedde88f524a745ca829141a2ffaaf` | `c369e567` + `cd95c65c` |

## Merge #1 — land/om-workspace (c369e567)

28 conflicts resolved:
- 14 @theirs (branch logic / new visibility).
- 3 `rust/app/src/main.rs` hunks → theirs.
- 7 rerere hits (verified `git diff :2:f f` / `:3:f f`, accepted).
- `factory-units.rs` mod restores; starters-legacy manual; web-not-found rm.

Post-resolution: 273 merge-touched source files comment-stripped; 132 `.sh` exec bits restored; repaired strip-truncated `${var##pat}` in `replay-automation-runs.sh` + `replay-factory-work-item-starters.sh`; `cargo fmt` across 12 touched crates.

Gate-4 fixes: fake-provider 29 clippy (unwrap/expect/panic/needless_borrow/collapsible → Result + unwrap_or_else); mastra-pg `lab_url` ×3 (`:factory` password); `pg-lab-run.sh` target-dir bind (bwrap read-only target EROFS).

## Merge #2 — cd95c65c land/harness (eaa98117)

`cd95c65c` parents = `171e6ba2` + `008b1063`. Criss-cross merge bases: `171e6ba2` (no transcript route; has `factory-web-not-found.rs`) and `7eb68941` (has transcript route + `get` import; no `factory-web-not-found.rs`). The combined tip must carry BOTH lineages.

Conflicts + resolution per file:
- `rust/parity/run-all-replays.sh` → **theirs** (`bbf36abb`).
- `rust/app/src/main.rs`, `rust/factory-live-sessions/src/live_session_controller.rs`, `rust/parity/fake-provider/src/main.rs`, `rust/parity/factory-source-control-sessions.rs`, `rust/factory-turn/src/rig_http.rs` → **ours** (`c369e567`); harness blob == `171e6ba2` (zero-change) for these.
- `rust/parity/factory-router.rs` → **mixed** (kept om-workspace `transcript_or_original` route + harness `factory_web_not_found` reference).
- `rust/app/Cargo.toml` → **ours**.
- `rust/parity/replay-factory-work-item-starters.sh` → **theirs**.
- `rust/parity/replay-factory-source-control.sh` → **ours**.
- `rust/parity/run-factory-unknown-route-http-oracle.sh` → **theirs** + L161 repair.

Repairs / fixes required:
- **Truncation repair**: 63 `rust/parity/*.sh` truncated by the harness `##`→`#` bug (`${var##PAT}` → `${var#`); all 63 full in `c369e567`; restored via awk longest-prefix match. ZERO mismatches; all `bash -n` pass.
- **Comment strip**: 6 `rust/parity/*.rs` + 106 `.sh` stripped; exec bit (100755) restored on the 106 `.sh`.
- **Build fixes** (combined tip did not compile until these):
  - `rust/parity/factory-router.rs` L12: restored `get` in `axum::routing::{any, get, post}`. The om-workspace `get(transcript_or_original)` route (base `7eb68941` lineage) was kept, but the merge had taken the harness `routing::{any, post}` import.
  - `rust/parity/factory-units.rs`: added `#[path = "factory-web-not-found.rs"] mod factory_web_not_found;`. The harness added the file and `factory_web_not_found::handle` reference but the mod declaration was dropped; `factory-router.rs` resolves it through `use super::*`.
- `rust/mastra-pg/src/lib.rs` verified correct superset (harness `thread_session_store` + om-workspace `om_swap`/`om_run_fence`/`factory_run_start`).

## Touched crates (merge #2, vs c369e567)

`rust/app` (Cargo.toml/Cargo.lock), `rust/mastra-memory` (Cargo.toml). `rust/parity/*` (114 files) has no Cargo.toml. Also `rust/audit.jsonl`, `context_notes.txt`.

## Gates (combined tip eaa98117)

Env: `CARGO_HOME=/cache/cargo-shared`, `CARGO_TARGET_DIR=~/src/isoloated/om-workspace/target`, `PGVECTOR_PREFIX=/home/lewis/.cache/pgvector-pg18`.

1. **G1 build** — `cargo build --offline --locked --manifest-path rust/app/Cargo.toml` → **Finished** (lock consistent).
2. **G2 gate** — `rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205` → **20/20 passed** (`passed:true`, `failed:[]`, behavior 289/289, held-out 50 fresh + 50 perturbed). Appends `rust/audit.jsonl` (staged).
3. **G3 replay** — `SCARLETT_REPLAY_PG_PORT=54340 bash rust/parity/run-rust-anything-app-replay.sh --build $CARGO_TARGET_DIR/debug/dev --port 41000 --ui-dist $PWD/node_modules/mastra/dist/factory --timeout 120` → **138/138 passed, fallback 0.0**.
4. **G4 per touched crate**:
   - `cargo clippy --manifest-path rust/app/Cargo.toml --all-targets -- -D warnings` → clean.
   - `cargo test --manifest-path rust/app/Cargo.toml --locked` → **371 passed, 0 failed, 35 ignored**.
   - `cargo clippy --manifest-path rust/mastra-memory/Cargo.toml --all-targets -- -D warnings` → clean.
   - `cargo test --manifest-path rust/mastra-memory/Cargo.toml --locked` → **10 passed, 0 failed**.

Known pre-existing reds ignored: check-source-languages offenders; mastra-contracts `include_str!` parity fixtures; unsafe-check SAFETY comments.