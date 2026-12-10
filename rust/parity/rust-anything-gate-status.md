# Rust Anything gate status

## Scope and result

Measured the isolated worktree at `a42778ba` plus slice commit `ff067386` (Rust Anything 5.2.0). The checked Rust Anything unit is `rust/review-approval-rs` (`scripts/review-approval/`); the native HTTP executable is `rust/app` (`dev`). No gate configuration was changed and the shipped app was not modified; `ff067386` only teaches the replay runner the `SCARLETT_REPLAY_PG_PORT` override. `cargo clippy --offline --locked --manifest-path rust/app/Cargo.toml --all-targets -- -D warnings` is clean and `cargo test` for the same manifest reports 317 passed, 0 failed, 19 ignored.

**Native app replay: PASS, 134/134 cases, fallback rate 0.0.** The factory UI shell, welcome page, native 404s, preflight, health/models/projects, missing-resource JSON, and all four Luna cases match their recorded TOMLs.

**Unit gate: 16/17 checks pass.** `behavior` (and `rust-anything report`) resolve the unit's `index.cjs` JS bridge, which `049d691d` deleted together with the TypeScript original `scripts/review-approval/` when the Velvet workers cut over to Rust; the stale-recording check also skips without the original. The full unit gate — 20/20 checks, 289/289 recorded cases, 50 fresh + 50 perturbed held-out inputs — was last measured at `4adc15b` while the original was present.

**Native app replay: FAIL, 21/128 cases passed; 107/128 failed.** Native-only mode deliberately disables the Node comparison fallback, so unmatched requests reach the native 501 fallback. This app replay result is distinct from the passing per-unit Rust Anything gate. Superseded for HTTP replay by the `gap/projects` slice measurement below.

## Factory projects slice (gap/projects, 2026-12-10)

Measured on the `gap/projects` worktree: `origin/main` `a42778ba` plus one lab commit that repoints the recorded `db_reset` effect at the slice's disposable PostgreSQL port (54347 → 55451). Rust Anything 5.2.0, PostgreSQL 18. The native app creates the pinned 90-table schema on first boot, so the replay runs against the recorded empty-database state. The cluster was initialized with `initdb -U factory --auth-local=trust --auth-host=scram-sha-256` and started on `127.0.0.1:55451` with a private socket directory.

```sh
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR=/home/lewis/src/scarlett-port-lab/gap-projects-target
export PGHOST=127.0.0.1 PGPORT=55451 PGUSER=factory PGPASSWORD=factory
export DATABASE_URL=postgres://factory:factory@127.0.0.1:55451/scarlett_rust_parity
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=scarlett-isolated-recording
export SCARLETT_PARITY_DISPOSABLE_DB=yes
export SCARLETT_PARITY_NATIVE_ONLY=yes
export MASTRA_TELEMETRY_DISABLED=1

cargo build --offline --locked --manifest-path rust/app/Cargo.toml
mise exec node@20.20.2 -- rust-anything app replay . --build "$CARGO_TARGET_DIR/debug/dev" --port 4541 --json
```

**Full replay: 129/134 cases passed; 0 cases answered by the original (fallback rate 0.0%).**

### Slice cases: before and after

| Case | Request | Recorded contract | At `4adc15bb` | At `a42778ba` + slice lab commit |
|---|---|---|---|---|
| `factory-projects` | `GET /web/factory/projects` | 200 `{"projects":[]}` | 501 `native_route_unavailable` | 200 native |
| `missing-factory-project` | `GET /web/factory/projects/00000000-0000-4000-8000-000000000001` | 404 `{"error":"Project not found"}` | 501 | 404 native |
| `missing-factory-board` | `GET /web/factory/projects/00000000-0000-4000-8000-000000000001/boards/work` | 404 `{"error":"Project not found"}` | 501 | 404 native |
| 60 generated traps over project and board subpaths (`trap-005`, `009`, `012`, `013`, `017`, `021`, `024`, `025`, `029`, `033`, `036`, `037`, `041`, `045`, `048`, `049`, `053`, `057`, `060`, `061`, `065`, `069`, `072`, `073`, `077`, `081`–`083`, `085`, `087`–`089`, `091`, `093`–`095`, `097`, `099`, `100`–`121`) | `GET` | 404: JSON `{"error":"Project not found"}` for decoded project/board segments, plain `404 Not Found` for empty segments and misplaced slugs | 501 | 404 native |

All 63 project and board cases match their recorded statuses and bodies with no Node fallback. Serving paths: `projects_or_original` and `project_or_original` in `rust/parity/factory-router.rs` (loopback and Origin gate, `factory_projects::list`/`get` storage reads); `boards_or_original` in `rust/parity/factory-board-routes.rs` (`factory_board_reads::get`; `read_board` refuses invalid and missing project identifiers before any Work-seeding delegation); and `rust/parity/factory-route-registry.rs` (plain `404 Not Found` for unregistered paths).

### Remaining replay failures (outside this slice)

| Case | Expected | Got | Cause and owner |
|---|---|---|---|
| `factory-ui` | 200 Mastra Studio bytes, `cache-control: no-cache`, `text/html; charset=utf-8` | native welcome HTML (`Mastra Server`), no `cache-control` | Studio SPA slice: the original Studio distribution is not wired into the native server |
| `luna-mcp-public-url` | 200 discovery JSON | 404 | Luna slice: replay needs the recording lab's `MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER` and public URL settings |
| `luna-gitlab-access-token-base-url-token-type` | 200 JSON status | HTML fallback | Luna slice: recording used the loopback GitLab fixture on `127.0.0.1:43933` |
| `luna-gitlab-webhook-secret-rejects-invalid-token` | 401 `{"error":"unauthorized","message":"Invalid GitLab webhook token"}` | 404 plain | Luna slice: webhook secret not configured in the replay environment |
| `luna-github-webhook-secret-rejects-invalid-signature` | 401 `{"error":"unauthorized","message":"Invalid GitHub webhook signature"}` | 401 `{"error":"unauthorized","message":"GitHub webhook secret is not configured"}` | Luna slice: webhook secret not configured in the replay environment |

## Exact commands

Run from the worktree root:

```sh
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR="$HOME/src/scarlett-port-lab/gap-ui-routes-target"

cargo build --offline --locked --manifest-path rust/app/Cargo.toml
mise exec node@20.20.2 -- rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205
mise exec node@20.20.2 -- rust-anything log . --json
mise exec node@20.20.2 -- rust-anything report rust/review-approval-rs --json --out /tmp/scarlett-rust-anything-gate-report
```

The app replay runs inside `bwrap --unshare-net` with a fresh disposable PostgreSQL cluster; `SCARLETT_REPLAY_PG_PORT` selects its port (default `54347`) and the runner rewrites the recorded `db_reset` guard port to match. Replay environment: `SCARLETT_PARITY_DISPOSABLE_DB=yes`, `DATABASE_URL=postgres://factory:factory@127.0.0.1:<port>/scarlett_rust_parity`, `PGHOST`/`PGPORT`/`PGUSER`/`PGPASSWORD`, `FACTORY_CREDENTIAL_ENCRYPTION_KEY`, `FACTORY_STATE_SECRET`, `SCARLETT_PARITY_NATIVE_ONLY=yes`, `MASTRA_TELEMETRY_DISABLED=1`, plus the Luna cases' `GITHUB_APP_*`, `GITLAB_*`, `SCARLETT_PARITY_LOCAL_GITLAB_STATUS=yes`, `MASTRACODE_PUBLIC_URL=https://factory.example.test/base`, `MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER=https://auth.example.test`, a synthetic GitHub App key, and a parity-lab GitLab status fixture on `127.0.0.1:43933`. The replay command:

```sh
SCARLETT_REPLAY_PG_PORT=55453 bash rust/parity/run-rust-anything-app-replay.sh \
  --build "$CARGO_TARGET_DIR/debug/dev" --port 4543 \
  --ui-dist "$REPO/node_modules/mastra/dist/factory" --timeout 120
```

`--ui-dist` points the app at the bundled Factory UI (`node_modules/mastra/dist/factory`); the recorded `factory-ui` body is that directory's `index.html`. A direct `rust-anything app replay <cases-repo> --build ... --port 4543 --timeout 120 --json` variant, run against a host PostgreSQL cluster with the same environment, produced the identical 134/134 result.

## Unit gate checks

16/17 checks pass on `ff067386` (Rust Anything 5.2.0). The `4adc15b` column keeps the 5.1.1 record for comparison; `size` and `api` are no longer 5.2.0 checks, and `held-out` is evaluated through `behavior`:

| Check | `4adc15b` (5.1.1) | `ff067386` (5.2.0) | Evidence |
|---|---|---|---|
| fmt | PASS | PASS | formatted |
| clippy | PASS | PASS | no warnings |
| cargo test | PASS | PASS | unit crate tests passed |
| unsafe | PASS | PASS | 5 unsafe uses, each with a `// SAFETY:` comment |
| lockfile | PASS | PASS | Cargo.lock matches Cargo.toml |
| advisories | PASS | PASS | cargo-deny reports yanked-version warnings only (`serde_core`), no errors |
| ported | PASS | PASS | no `unimplemented!`, `todo!` or panic-only port body |
| size | PASS (66 Rust / 18 TS lines, 3.7x) | not a 5.2.0 check | — |
| literals | PASS | PASS | `"canceled"` recorded literal at `src/port.rs:23`, original never spells it |
| runtime | PASS | PASS | no program started, library loaded, or external file included |
| spawns | PASS | PASS | port starts no other program |
| tests | PASS | PASS | 2 tests, 2 assertions |
| error cases | PASS | PASS | original fails on purpose nowhere |
| panics | PASS | PASS | no unwrap/expect/panic where the original returns an error |
| build | PASS | PASS | built `rust/review-approval-rs/review_approval_rs.node` |
| recording | PASS (289/289) | PASS | 289 recorded, unchanged; 289 generated, 0 dropped |
| coverage | PASS | PASS | every export has a recorded case |
| api | PASS (`approvesCurrentHead`) | not a 5.2.0 check | — |
| behavior | PASS (289/289) | NOT RUNNABLE | needs `index.cjs`, deleted with the TS original at `049d691d` |
| held-out | PASS (50 fresh + 50 perturbed, seed `20261205`) | NOT RUNNABLE | evaluated through `behavior` |

Gate JSON: `port=4207c54c0184a376`, `passed=false`, `failed=["behavior"]`, 16/17 checks. The audit log records Rust Anything 5.2.0 at source commit `ff067386b896650b2eac4022b4caad2ef24edc25`.

## Native app replay results

The 134-case recording is 121 `trap-*` path traps plus 13 named contracts. At `4adc15b` (128 cases, Rust Anything 5.1.1): 21 passed, 107 failed with `501 native_route_unavailable` from the disabled-original fallback, and the four named 200-expected cases failed. The UI shell, catch-all, and Luna cases were ported natively between `4adc15b` and `a42778ba` (`52a27b0f`, `d0d254a0`, `6739cefb`, `8a5d6e29`, `62702c59`, `ce76e2c0`, `3680fbba`, `3e512e51`; Luna recordings `6129943a`, `8f5acf38`). Every case now matches:

| Case | Request | Recorded result | `4adc15b` | `ff067386` |
|---|---|---|---|---|
| `factory-ui` | `GET /` | 200 Factory SPA shell (6853 B, `text/html; charset=utf-8`, `cache-control: no-cache`) | 501 | 200 |
| `unknown-route` | `GET /parity-not-a-real-route` | 200 deployer welcome page (13804 B, `text/html`) | 501 | 200 |
| `trap-001-get-rust-anything-missin` | `GET /rust-anything-missing` | 200 deployer welcome page | 501 | 200 |
| `trap-002…trap-121-get-web` (120 cases) | `GET /web/...` (accept: json) | 404 `404 Not Found`, `text/plain; charset=UTF-8` | 501 | 404 |
| `missing-factory-board` / `missing-factory-project` | `GET /web/factory/projects/<id>[/boards/work]` | 404 `{"error":"Project not found"}` | pass | 404 |
| `native-health-preflight` | `OPTIONS /health` | 204 | pass | 204 |
| `factory-health` / `factory-models` / `factory-projects` | `GET /web/...` | 200 JSON | pass | 200 |
| `luna-github-webhook-secret-rejects-invalid-signature` / `luna-gitlab-webhook-secret-rejects-invalid-token` | webhook credentials | 401 `{"error":"unauthorized",...}` | recorded later | 401 |
| `luna-gitlab-access-token-base-url-token-type` / `luna-mcp-public-url` | config + MCP metadata | 200 | recorded later | 200 |

Catch-all policy, all native: the `serve_ui` layer in `rust/app/src/main.rs` serves `GET /` and SPA assets from `MASTRACODE_UI_DIST` through `rust/parity/factory-spa.rs::UiDist::serve` (file or `index.html` shell, `text/html; charset=utf-8`, `Cache-Control: no-cache`, loopback-only host/origin gate, CORS). `rust/parity/factory-route-registry.rs` routes unmatched GET/HEAD outside the server-owned prefixes (`/api`, `/mcp`, `/docs`, dot-suffixed paths, `/web+json`) to the deployer welcome page; registered `/web/*` and `/api/*` JSON routes answer Hono `404 Not Found` (`text/plain; charset=UTF-8`) when the resource is absent; `OPTIONS` gets preflight. All 134 contracts match with zero fallback cases.

## Report subcommand

At `4adc15b`, `rust-anything report rust/review-approval-rs --json --out <dir>` reported 289 cases / 289 matched, exact comparison, 0 fallback cases, `enabled=false`, and a measured benchmark speedup of `0.01346x`. On current main it resolves the unit's `index.cjs`, deleted at `049d691d`, and fails with `not_found`. `rust-anything log . --json` currently shows 1 entry (the local audit log was reset since `4adc15b`; it carries one gate entry per run).