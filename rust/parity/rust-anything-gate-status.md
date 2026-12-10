# Rust Anything gate status

## Scope and result

Measured the isolated clone at `4adc15bb859ad2803bf58b496133c106e39710c3` (Rust Anything 5.1.1). The checked Rust Anything unit is `rust/review-approval-rs` (`scripts/review-approval/`); the native HTTP executable is `rust/app` (`dev`). No gate configuration was changed, and the shipped app was not modified.

**Unit gate: PASS, 20/20 checks; 289/289 recorded behavior cases and 50 fresh + 50 perturbed held-out inputs matched.**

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

Run from the clone root (`/home/lewis/.cache/scarlett-rust-anything-gate.rf99aR`):

```sh
export CARGO_HOME=/cache/cargo-shared
export CARGO_TARGET_DIR="$HOME/.cache/scarlett-rust-anything-gate-target"
export TMPDIR="$HOME/.cache/tmp"
export RUSTC_WRAPPER=

cargo build --offline --locked --manifest-path rust/app/Cargo.toml
mise exec node@20.20.2 -- rust-anything gate rust/review-approval-rs --json --held-out-cases 50 --held-out-seed 20261205
mise exec node@20.20.2 -- rust-anything log . --json
mise exec node@20.20.2 -- rust-anything report rust/review-approval-rs --json --out /tmp/scarlett-rust-anything-gate-report
```

The native app replay was run inside `bwrap --unshare-net` with a fresh disposable PostgreSQL cluster at `127.0.0.1:54339`; only the synthetic `scarlett_rust_parity` database was reset. Replay environment: `SCARLETT_PARITY_DISPOSABLE_DB=yes`, `DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity`, `PGHOST=127.0.0.1`, `PGPORT=54339`, `PGUSER=factory`, `PGPASSWORD=factory`, `FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=`, `FACTORY_STATE_SECRET=scarlett-isolated-recording`, `SCARLETT_PARITY_NATIVE_ONLY=yes`, `MASTRA_TELEMETRY_DISABLED=1`. The exact replay command inside that isolated environment was:

```sh
mise exec node@20.20.2 -- rust-anything app replay . --build "$CARGO_TARGET_DIR/debug/dev" --port 43119 --json
```

The cluster was initialized with `initdb -D "$HOME/.cache/scarlett-rust-anything-gate-pg" -U factory --pwfile=<(printf factory) --auth-local=trust --auth-host=scram-sha-256`, started with `pg_ctl` bound to `127.0.0.1:54339` and a private socket directory, then stopped after replay. An initial replay attempt without the required disposable-DB opt-in was refused by the recorded `db_reset` guard and is not counted as a replay result.

## Unit gate checks

All checks passed:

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

Gate JSON: `port=4207c54c0184a376`, `passed=true`, `failed=[]`. The audit log records Rust Anything 5.1.1 at source commit `4adc15bb859ad2803bf58b496133c106e39710c3`, with 20/20 checks passed.

## Native app replay failures (by cause)

The 107 failing contracts all fail through the same disabled-original fallback: `rust/app/src/main.rs::original::proxy` (lines 45–55) returns status 501 and `{"error":"native_route_unavailable"}` for `Original::Disabled`; requests are dispatched/delegated by `rust/parity/factory-router.rs` / `units::router`. The request path for each named case is recorded in `rust/app-cases/http/<case>.toml`.

1. **Expected 200, received 501 (4 cases).** The recorded success routes have no native response in this native-only build:
   - `factory-projects`: `GET /web/factory/projects`
   - `factory-ui`: `GET /`
   - `trap-001-get-rust-anything-missin`: `GET /rust-anything-missing`
   - `unknown-route`: `GET /parity-not-a-real-route`

2. **Expected 404, received 501 (103 cases).** These missing-resource and generated path-trap requests are also routed to the disabled-original fallback instead of returning the recorded not-found contract:
   - `missing-factory-board`: `GET /web/factory/projects/00000000-0000-4000-8000-000000000001/boards/work`
   - `missing-factory-project`: `GET /web/factory/projects/00000000-0000-4000-8000-000000000001`
   - `trap-{NNN}-get-web` for NNN = `002–011`, `014–023`, `025–032`, `034–035`, `037–052`, `054–059`, `061–071`, `074–081`, `083–086`, `089–093`, `095–096`, `098–099`, `101–103`, `105–108`, `110–113`, `115–118`, `120–121`. For each ID, `<case>.toml` gives the exact encoded `GET` path; these cases exercise `/web/{slug}/projects`, `/models`, `/factory/{slug}`, `/config/{slug}`, project and board subpaths, blank segments, and Unicode/encoded path segments.

**Shared response mismatches:** all 107 failures have status, body, `access-control-expose-headers`, and `vary` differences. The body differs by the native error object instead of the recorded route response. The `content-type` differs in 95 cases; `cache-control` differs for `factory-ui`. These are all consequences of the fallback, not failures in `review-approval-rs`.

## Report subcommand

`rust-anything report rust/review-approval-rs --json --out /tmp/scarlett-rust-anything-gate-report` reported 289 cases / 289 matched, exact comparison, 0 fallback cases, and `enabled=false`. Its measured benchmark speedup was `0.01346x` (Rust ~2,328 ns vs original ~31 ns per call on the reported machine); this performance result does not change the passing behavior gate.
