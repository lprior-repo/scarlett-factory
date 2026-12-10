# Rust Anything gate status

## Scope and result

Measured on branch `gap/web-paths` (slice: dynamic web paths) off `origin/main` `a42778ba`, with Rust Anything 5.2.0 and the toolchain pinned by `rust-toolchain.toml` (1.97.1). The native HTTP executable is `rust/app` (`dev`); the checked Rust Anything unit is `rust/review-approval-rs` (`scripts/review-approval/`).

**Native app replay: PASS — 134/134 cases; 0 failures; 0% original-server fallback.**

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched** (measured at `4adc15bb`; `review-approval-rs` sources are unchanged since — `049d691d` only removed the deleted Velvet TypeScript/CJS entry points).

This slice verifies the dynamic web-path families natively: `/web/{slug}/projects[/uuid[/boards/work]]`, `/web/{slug}/models`, `/web/factory/{slug}[/uuid[/boards/work]]`, `/web/config/{slug}`, and the `/web/factory/projects/{id}` detail/board/work trap shapes. Known slugs serve their recorded 200s; unknown slugs serve their recorded 404 trap contracts with no 501 fallback. At the last recorded gate (`4adc15bb`, Rust Anything 5.1.1) 107 of 128 cases failed with `501 native_route_unavailable`; those native contracts landed through the merged project/config/intake slices, and this slice records the verified state, the canonical before/after, and the replay-namespace fix that makes the canonical harness runnable on a clean environment.

## Slice before/after

| Stage | Revision | Replay | Result |
|---|---|---|---|
| Before | `a42778ba` (origin/main) + harness fix | canonical full replay | 134/134 pass, 0 fail, 0% fallback |
| After | `gap/web-paths` (harness fix + this doc) | canonical full replay | 134/134 pass, 0 fail, 0% fallback |

Both runs used the same harness, disposable cluster, build, case set, and UI distribution; the only code differences are the replay-namespace Node fix and this document. Evidence: `~/src/scarlett-port-lab/gap-web-paths-canonical-baseline.json` and `~/src/scarlett-port-lab/gap-web-paths-canonical-after.json` (`rust-anything app replay --json`).

### Dynamic web-path family (124 cases, all at expected statuses, all native)

Every trap returns 404 with `vary: Origin` and `access-control-expose-headers: Content-Length,X-Requested-With,WWW-Authenticate`. `content-type` is `text/plain; charset=UTF-8` for the non-projects families, for empty path segments, and for work-item subpaths; `application/json` for `/web/factory/projects/{id}` paths with a non-empty project id.

| Route shape | Cases | Expected | Before | After |
|---|---|---|---|---|
| `GET /web/factory/projects` | factory-projects | 200 JSON | 200 | 200 |
| `GET /web/config/models` | factory-models | 200 JSON | 200 | 200 |
| `GET /web/factory/projects/{uuid}` | missing-factory-project | 404 JSON | 404 | 404 |
| `GET /web/factory/projects/{uuid}/boards/work` | missing-factory-board | 404 JSON | 404 | 404 |
| `/web/{slug}/projects[/uuid[/boards/work]]`, unknown slug | trap-002, 004-005, 010, 016, 018, 025-026, 028, 034, 040, 042, 045, 050, 052, 058, 064-066, 074, 076, 083-084, 090, 093, 096, 102, 107, 112, 117 (30) | 404 text/plain | 404 | 404 |
| `/web/{slug}/models`, unknown slug | trap-003, 011, 019, 027, 035, 043, 051, 059, 067, 075 (10) | 404 text/plain | 404 | 404 |
| `/web/factory/{slug}[/uuid[/boards/work]]`, unknown slug | trap-006, 008-009, 014, 020, 022, 029-030, 032, 038, 044, 046, 049, 054, 056, 062, 068-070, 078, 080, 085-086, 092, 095, 098, 103, 108, 113, 118 (30) | 404 text/plain | 404 | 404 |
| `/web/config/{slug}`, unknown slug | trap-007, 015, 023, 031, 039, 047, 055, 063, 071, 079 (10) | 404 text/plain | 404 | 404 |
| `/web/factory/projects/{id}` with `/boards/{slug}` or `/{slug}/work` subpaths, unknown id/slug | trap-012, 013, 017, 021, 024, 033, 036, 037, 041, 048, 053, 057, 060, 061, 072, 073, 077, 081, 082, 087, 088, 089, 094, 097, 099, 100, 104, 105, 106, 109, 110, 111, 114, 115, 116, 119, 120, 121 (38) | 404 JSON (non-empty project id) / 404 text/plain (empty segments, work subpaths) | 404 | 404 |

Traps span percent-encoded Unicode slugs (héllo wörld, 日本語, İstanbul, straße, ïlïk ïrmak, ZWJ family, NBSP), combining-mark slugs, empty segments, and the zero UUID. Each ID has its exact request in `rust/app-cases/http/<case>.toml`.

### Remaining families (10 cases, all native, all at expected statuses)

| Case | Contract | Result |
|---|---|---|
| factory-health, native-health-bare-options, native-health-preflight | `GET /health` 200/204, OPTIONS 204 | pass |
| luna-github-webhook-secret-rejects-invalid-signature | `POST /web/github/webhook` 401 with generated RSA app key | pass |
| luna-gitlab-access-token-base-url-token-type | `GET /web/gitlab/status` 200 against the local GitLab status fixture | pass |
| luna-gitlab-webhook-secret-rejects-invalid-token | `POST /web/gitlab/webhook` 401 | pass |
| luna-mcp-public-url | `GET /.well-known/oauth-protected-resource/mcp` 200 with public URL and MCP authorization server set | pass |
| factory-ui | `GET /` 200, recorded Studio `index.html` bytes | pass (requires `--ui-dist`) |
| unknown-route | `GET /parity-not-a-real-route` 200 SPA fallthrough | pass |
| trap-001-get-rust-anything-missin | `GET /rust-anything-missing` 200 SPA fallthrough | pass |

## Exact commands

Run from the worktree root:

```sh
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR="$HOME/src/isoloated/gap-web-paths-target"
export TMPDIR="$HOME/src/isoloated/gap-web-paths-lab"
cargo build --offline --manifest-path rust/app/Cargo.toml

env -i \
  PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.local/share/mise/shims:/usr/bin:/bin" \
  HOME="$HOME" XDG_RUNTIME_DIR=/run/user/1000 TMPDIR="$TMPDIR" \
  MISE_TRUSTED_CONFIG_PATHS="$HOME/.config/mise/config.toml" \
  CARGO_HOME=/cache/cargo-shared CARGO_TARGET_DIR="$CARGO_TARGET_DIR" \
  TARGET_REAPER_RUN_ROOT="$HOME/src/isoloated/gap-web-paths-lab/reaper-root" \
  SCARLETT_REPLAY_PORT=4542 \
  rust/parity/run-rust-anything-app-replay.sh \
    --ui-dist "$PWD/node_modules/mastra/dist/factory" --port 4542
```

The harness initializes a fresh disposable PostgreSQL 18 cluster inside `bwrap --unshare-net` on `127.0.0.1:54347`, generates the GitHub app key, compiles and starts the GitLab status fixture on `43933`, sets the Luna launch environment for the full replay, and runs:

```sh
rust-anything app replay "$CASES_REPO" --build "$CANDIDATE" --port 4542 --timeout 60 --json
```

`TARGET_REAPER_RUN_ROOT` bypasses `target-reaper-scratch`, whose own scratch environment does not start under `env -i`; `MISE_TRUSTED_CONFIG_PATHS` keeps the outer `mise exec node@20.20.2` resolver working without a login shell. `--ui-dist` points at the installed `@mastra/factory` Studio distribution (`node_modules/mastra/dist/factory`), whose `index.html` is byte-identical to the recorded `factory-ui` body.

## Replay namespace fix (this slice)

`rust/parity/run-rust-anything-app-replay.sh` resolves the recorder (`rust-anything`) through `mise exec node@20.20.2`. The recorder's `#!/usr/bin/env node` shebang then resolves `node` inside `bwrap --clearenv` to the mise node shim, whose `mise` rejects the untrusted global config and kills the replay before the first case. The fix resolves the real Node directory outside the namespace (`mise exec node@20.20.2 -- which node`, or the ambient `node` when `RUST_ANYTHING_BIN` is set), validates it, and prepends it to the namespace `PATH`. Commit `1f1902f3`.

## Unit gate checks

All checks passed (measured at `4adc15bb`):

| Check | Result | Evidence |
|---|---|---|
| fmt | PASS | formatted |
| clippy | PASS | no warnings |
| cargo test | PASS | passed |
| unsafe | PASS | 5 unsafe uses, each with a `// SAFETY:` comment |
| lockfile | PASS | Cargo.lock matches Cargo.toml |
| advisories | PASS | no known advisories (cargo-deny) |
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

Gate JSON: `port=4207c54c0184a376`, `passed=true`, `failed=[]`.

## Native app replay failures

None at 134/134. History: the `4adc15bb` gate recorded 21/128 with 107 `501 native_route_unavailable` failures; the intermediate ad-hoc baseline at `a42778ba` (host network, no Luna launch environment, no UI distribution) recorded 129/134 with the same five causes — `factory-ui` without `--ui-dist` and the four Luna cases without their generated key, fixture, and public-URL environment. The canonical harness supplies all five, and the dynamic web-path families never regressed: they pass natively in every run since the project/config/intake slices landed.

## Report subcommand

`rust-anything report rust/review-approval-rs --json --out /tmp/scarlett-rust-anything-gate-report` reported 289 cases / 289 matched, exact comparison, 0 fallback cases, and `enabled=false`. Its measured benchmark speedup was `0.01346x` (Rust ~2,328 ns vs original ~31 ns per call on the reported machine); this performance result does not change the passing behavior gate.