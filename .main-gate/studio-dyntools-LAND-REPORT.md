# LAND-REPORT — land/studio-dyntools

- **Worktrees pruned**: `/home/lewis/src/isoloated/LandStudioDynTools` (`land/studio-dyntools`, `fb4d003f`), `/home/lewis/src/isoloated/studio-dyntools` (`land/studio-dyntools-gated`, `6266d668`)
- **Fleet report preserved**: `.main-gate/studio-dyntools-fleet-LAND-REPORT.md` (was the untracked `LAND-REPORT.md` in the gated worktree)
- **Base**: `a6c20128` (origin/main after om-workspace landing)
- **Merge commit**: `b50d0355` "merge: studio-dyntools into main" (parents `a6c20128` + `6266d668`)
- **Pushed**: `origin/main = b50d0355`; `origin/land/studio-dyntools` deleted.

## What the branch carried

Studio SPA + dynamic-tools parity on top of the harness recorder lineage: M1 `aa2929ce` merged `land/studio-dyntools` (studio SPA, dynamic tools), M2 `6266d668` merged `land/harness` (harness recorder, session recovery, suspended-run parity). Fleet-side resolutions are recorded in the preserved fleet report.

## Main-side conflict resolutions (16 files)

- `rust/app/Cargo.toml` — ours `mastra-contracts` dep line + theirs sorted `tokio` block; hyper/hyper-util auto-merged.
- `rust/app/src/main.rs` — union imports (`hyper::body::Incoming` + main's `local_sandbox`); listener bind → **theirs** plain `TcpListener::bind` (main's `tap_io` TCP_NODELAY is redundant: `http1_serve::serve` sets NODELAY per connection itself); tip-only `let sessions` + `Extension(sessions)` dropped (registry ctor now `SessionRegistry::new(sandboxes)`, wired through `ProjectReads.sessions`); serve stack → **theirs** (`host_gate` middleware + `http1_serve::serve`).
- `rust/app/src/{lib.rs,original.rs}`, `rust/app/src/session_runtime/{live,mod,registry,send_message,state}.rs` — rerere/ours: studio lineage pre-dated main's om refactor; main content wins.
- `rust/app/src/session_runtime/registry.rs` — main's `new(sandboxes: LocalFactorySandbox)`.
- `rust/factory-turn/src/turn_loop.rs` — **union**: main's `TurnStart`/`drive_from`/`resume_turn_with` path kept whole; branch's `drive_turn_seeded` re-added as a delegating wrapper (seeds `run/text/finish_reason/steps/step_records/pending`, builds `TurnStart`, calls `drive_from`).
- `rust/factory-turn/src/responses_stream.rs` — theirs: `fail_fast` `error`/`response.failed` branch (superset of main's completed-only check).
- `rust/mastra-pg/src/lib.rs` — keep only `pub mod thread_transfer;` (`thread_session_store` already on main).
- `rust/parity/run-all-replays.sh` — ours (main's webhook-ingress case).
- `rust/parity/factory-spa.rs` — theirs (HEAD-aware `CL` asset list, 6d78ac83).
- `rust/parity/fake-provider/src/main.rs` — ours ×9 (main's graceful fallback / let-chain style); branch's now-dead `die()` helper deleted.
- `rust/parity/harness-recorder/record-session-create.mjs` — UD: kept ours (main owns it; branch deleted).

## Gate fixes after first red battery

1. `main.rs` — restored-then-dropped `axum::serve::ListenerExt` import once listener resolution moved to theirs (E0308 `TapIo` vs `TcpListener`).
2. `turn_loop.rs` — removed 7 unneeded `mut`s in `drive_turn_seeded` (body only moves values into `TurnStart`).

## Battery (`.main-gate/battery-om.sh`) — green at `b50d0355`

| Gate | Result |
|---|---|
| app clippy `--all-targets -D warnings` | exit 0 |
| app tests (`--profile dev`) | exit 0 |
| unit gate (`review-approval-rs`, held-out 50, seed 20261205) | exit 0, 0 unchecked / 0 known-diffs / 0 dropped |
| app replay (port 46317) | exit 0 |
| 11 crate test suites | passed=0 failed=0 each (DB-gated ignored) |

First red run at `9aa25bc9` (pre-amend): app clippy/tests E0599 `tap_io` + E0308; fixed above and amended into `b50d0355`.
