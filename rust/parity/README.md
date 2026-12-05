# Rust Anything parity runs

Use a disposable copy of Scarlett with installed dependencies, no `.env*` files, and no credentials. Rust Anything runs the real app. Run the server, recorder, and disposable PostgreSQL (with `pgvector` installed) together in a network namespace with only loopback and a clean environment. Keep the repository and database on the writable scratch mount and use an empty `HOME`; do not mount the real service's database, sandbox, GitHub/JJ state, or sockets into the lab.

## Install and discover

```sh
npm i -g rust-anything
rust-anything setup
rust-anything doctor
rust-anything analyze . --whole-app --json
```

The verified tool version was 5.1.1. Use Node 22.19 or newer to run Scarlett. On OMP, expose the setup-installed skill directory through `~/.agents/skills/rust-anything`; link the **directory**, not just `SKILL.md`, so the bundled whole-app and TypeScript guides resolve.

`rust-anything go -- npm run build` was tried on the copy. The build's generated dependency installation failed with `ERESOLVE` between `@mastra/mcp` and `@mastra/core`. A smaller `go` run profiled `merge --once` against 1,024 synthetic terminal cards instead. That found no hot approval predicate; the first port was selected as a small parity unit, not as a speed optimization.

## Approval unit

From the scratch repository root, this is already bridged with `--end-state scaffold`. Run `record` only to intentionally refresh the baseline; `diff` and `gate` use the checked-in recording.

```sh
rust-anything record rust/review-approval-rs --inputs rust/parity/approval-inputs.jsonl --sandbox
rust-anything build rust/review-approval-rs
rust-anything diff rust/review-approval-rs
rust-anything bench rust/review-approval-rs
rust-anything gate rust/review-approval-rs --json-events
```

Observed: 289/289 exact recorded matches, 50 fresh and 50 perturbed inputs matched, and every gate check passed. The measured per-call costs were about 10 ns in TypeScript and 396 ns in Rust **through N-API**. The TypeScript merge worker still uses the TypeScript predicate. The Rust predicate forbids unsafe code; the generated N-API adapter contains the five documented unsafe uses checked by the gate. JS strings with lone surrogates cannot travel through this adapter, so the scaffold is not a drop-in for arbitrary JavaScript values.

## Merge worker

Build the worker and replay driver, then point the runner at the real Node executable, the native Rust Anything executable from the npm package, and both binaries:

```sh
cargo build --locked --manifest-path rust/velvet-merge-rs/Cargo.toml
cargo build --locked --manifest-path rust/browser-parity/Cargo.toml --bin merge-worker-replay
bash rust/parity/run-worker.sh merge /path/to/node /path/to/rust-anything \
  rust/browser-parity/target/debug/merge-worker-replay \
  rust/velvet-merge-rs/target/debug/velvet-merge
```

The runner copies the reference sources and uses Bubblewrap with no external network and no real home directory. Each case that touches a repository starts with a fresh local bare Git remote and exercises real Git and JJ. Local fixtures stand in for Factory HTTP, the GitHub CLI, and `moon ci`. Rust Anything records and replays the exit status, stdout, stderr, and fixture observations: the remote main commit and tree, the GitHub and gate calls, and the saved refusal or deferral JSON. It normalizes timestamps; the other observations are compared as recorded. The runner prints where it stored the cases and report.

Both implementations matched all 20 one-shot cases. The cases cover stale and terminal approvals, one merge per pass, closed and moved PRs, conflicts, green and red main, retry after main advances, the 60-line gate failure report, and bad CLI usage. This is a CLI replay result, not a Rust Anything unit gate or a live cutover. It does not cover real GitHub access or gate cancellation.

## Factory feeder

Build the candidate, then use the isolated runner to record the original and replay both binaries:

```sh
cargo build --locked --manifest-path rust/velvet-feeder-rs/Cargo.toml
cargo build --locked --manifest-path rust/browser-parity/Cargo.toml --bin feeder-worker-replay
bash rust/parity/run-worker.sh feeder /path/to/node /path/to/rust-anything \
  rust/browser-parity/target/debug/feeder-worker-replay \
  rust/velvet-feeder-rs/target/debug/velvet-feeder
```

Omit the final argument to replay only the original. The lab uses disposable loopback Factory endpoints, a fixture `bd`, and a fresh home. No real bead tracker, Dolt remote, or Factory project is accessed. The transcript records HTTP methods, paths, bodies and response statuses, the ordered bead commands, the resulting beads and the feeder's saved state. Transition IDs are compared as unique UUID v4 values rather than literal random strings; Rust Anything normalizes timestamps.

Both runners use Node only in the original's namespace. Native replay checks that the Node executable is inaccessible.

Both binaries matched 15/15 cases: five named scenarios and ten CLI traps. Named cases cover idempotent board and repository updates, review policy, both intake-route gates, priority and model assignment, legacy deduplication, owner-held claims, settlement, failed Dolt push recovery, and resumption of a stranded intake card. Decision cases cover paging, stale-stage rejection, retry after `429`, parking after `422`, and comment deduplication. After a card-create `503`, both binaries released the claim, pushed, exited `1`, and dispatched the bead next pass. The fixture records both exit statuses and bead states, omitting only V8 stack frames.

This is CLI replay evidence, not a Rust Anything unit gate or a live cutover. Live Factory/Dolt and all JavaScript date and text-boundary cases are not covered. TypeScript remains authoritative.

## Bounded worker service loops

Build the unmodified Rust workers as shown above and pass their binaries and the real Node executable:

```sh
bash rust/parity/run-worker-service.sh /path/to/node \
  rust/velvet-merge-rs/target/debug/velvet-merge \
  rust/velvet-feeder-rs/target/debug/velvet-feeder
```

This checks immediate execution and idle SIGTERM/reaping with both shipped TypeScript and Rust binaries. Merge checks local gate effects, red-main deferral, and a restart that reads the saved key without running the gates again. The active-gate check sends SIGTERM to the worker itself after the gate starts: both workers exit without changing remote `main` or saving state, and both leave gate descendants alive until the fixture cleans them up. Feeder checks state persistence across its immediate pass and restart when Factory is unavailable. Separate namespaces keep Node inaccessible for the native processes. The full two- or five-minute cadence, service-manager group cancellation, and live provider behavior are not covered.

## HTTP baseline

Inside the isolated namespace, initialize a fresh PostgreSQL cluster and have it listen on `127.0.0.1:54339`, with a test-only `factory` role allowed to create databases. Set the following **synthetic** configuration there, not in your shell profile or Scarlett's production config:

```sh
export PGHOST=127.0.0.1 PGPORT=54339 PGUSER=factory
export DATABASE_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=scarlett-isolated-recording
export SCARLETT_PARITY_DISPOSABLE_DB=yes
```

The reset drops and recreates only `scarlett_rust_parity` and refuses to run without the exact opt-in and test URL above. The saved `rust/app-cases/rust-anything.json` invokes it on replay. Leave replay's `PORT` available for the tool to set.

```sh
reset='test "$SCARLETT_PARITY_DISPOSABLE_DB" = yes && test "$DATABASE_URL" = postgres://factory:factory@127.0.0.1:54339/scarlett_rust_parity && dropdb --if-exists -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity && createdb -h 127.0.0.1 -p 54339 -U factory scarlett_rust_parity'
# Re-record only when deliberately refreshing the baseline.
rust-anything app record . --name scarlett --http --inputs rust/parity/http-inputs.jsonl \
  --ready-timeout 30 --db-reset "$reset" -- npm run dev
rust-anything app replay .
```

To reproduce the disposable Rust proxy experiment, generate a front door **only** in the scratch copy. Do not expose the generated listener to other interfaces outside the isolated namespace: it binds to `0.0.0.0`, and upgraded connections and authenticated traffic were not verified.

```sh
rust-anything app front-door . --no-check --json
cargo build --manifest-path rust/app/Cargo.toml
rust-anything app replay . --build rust/app/target/debug/dev
rust-anything obligations . --check
rust-anything app lift . --json
```

Both original and proxy passed 128/128 cases (seven named requests and 121 generated cases); the proxy served none without Node. These are startup, read, and rejection cases against an empty database. They do not prove state changes, outbound effects, authenticated sessions, or streaming. The generated proxy is not shipped. `app lift` refused the experiment: no unit was wired. `obligations --check` also reported 68 uncovered items and six unattested inventory families.

## Native HTTP experiment

Only in the isolated lab, generate the front door and replace its entry point with the guarded, loopback-only candidate below. In `rust/app/Cargo.toml` add `base64 = "0.22"`, `chrono = "0.4"`, `flate2 = "1"`, `form_urlencoded = "1"`, `ryu-js = "=1.0.4"`, `serde` with `derive`, `serde_json` with `float_roundtrip`, `preserve_order`, and `raw_value`, `sha2 = "0.10"`, `thiserror = "2"`, and `sqlx = "0.8"` with default features off and `chrono`, `derive`, `json`, `postgres`, and `runtime-tokio`. Native asset serving needs Linux with `openat2`, `rustix = "1"` with `fs`, `tokio-util = "0.7"` with `io`, and the `fs` feature on the existing Tokio dependency. Let Cargo update the lab lockfile. The generated `original.rs` must preserve the request's `Host` and `Origin` on the fixed loopback upstream; Factory uses them for local authentication. Use a separate recording root for the supplemental health cases.
Board snapshot refreshes use Tokio's `sync` feature.
Filter options use `icu_collator = "=2.4.0"`, `icu_locale = "=2.4.0"`, and `indexmap = "2"`.
Encrypted sandbox environment writes use `aes-gcm = "0.10.3"`.
Bulk attention receipts use `futures-util = { version = "0.3", default-features = false, features = ["std"] }`.
Native skill frontmatter reads use `saphyr = "=0.0.6"` and `saphyr-parser = "=0.0.6"`.

```sh
lab=$PWD
mkdir -p "$lab/health-replay"
cp rust/parity/factory-front-door.rs rust/app/src/main.rs
cp rust/parity/factory-spa.rs rust/app/src/factory_spa.rs
cp rust/parity/factory-attention-bulk.rs rust/app/src/units/factory_attention_bulk.rs
cp rust/parity/factory-attention-cursor.rs rust/app/src/units/factory_attention_cursor.rs
cp rust/parity/factory-attention-list.rs rust/app/src/units/factory_attention_list.rs
cp rust/parity/factory-attention-page.rs rust/app/src/units/factory_attention_page.rs
cp rust/parity/factory-attention-query.rs rust/app/src/units/factory_attention_query.rs
cp rust/parity/attention-page-inputs.jsonl rust/app/src/units/
cp rust/parity/factory-attention-receipts.rs rust/app/src/units/factory_attention_receipts.rs
cp rust/parity/factory-audit-read.rs rust/app/src/units/factory_audit_read.rs
cp rust/parity/factory-audit-write.rs rust/app/src/units/factory_audit_write.rs
cp rust/parity/factory-automation-ingress.rs rust/app/src/units/factory_automation_ingress.rs
cp rust/parity/factory-automation-runs.rs rust/app/src/units/factory_automation_runs.rs
cp rust/parity/factory-board-create.rs rust/app/src/units/factory_board_create.rs
cp rust/parity/factory-board-cursors.rs rust/app/src/units/factory_board_cursors.rs
cp rust/parity/factory-board-delete.rs rust/app/src/units/factory_board_delete.rs
cp rust/parity/factory-board-reads.rs rust/app/src/units/factory_board_reads.rs
cp rust/parity/factory-board-replace.rs rust/app/src/units/factory_board_replace.rs
cp rust/parity/factory-boards.rs rust/app/src/units/factory_boards.rs
cp rust/parity/factory-build-history.rs rust/app/src/units/factory_build_history.rs
cp rust/parity/factory-card-activity-read.rs rust/app/src/units/factory_card_activity_read.rs
cp rust/parity/factory-card-decisions.rs rust/app/src/units/factory_card_decisions.rs
cp rust/parity/factory-card-search.rs rust/app/src/units/factory_card_search.rs
cp rust/parity/factory-decision-actions.rs rust/app/src/units/factory_decision_actions.rs
cp rust/parity/factory-decision-attention.rs rust/app/src/units/factory_decision_attention.rs
cp rust/parity/factory-decision-attention-sql.rs rust/app/src/units/factory_decision_attention_sql.rs
cp rust/parity/factory-decision-list.rs rust/app/src/units/factory_decision_list.rs
cp rust/parity/factory-decision-query.rs rust/app/src/units/factory_decision_query.rs
cp rust/parity/factory-decision-retry.rs rust/app/src/units/factory_decision_retry.rs
cp rust/parity/factory-disabled-integrations.rs rust/app/src/units/factory_disabled_integrations.rs
cp rust/parity/factory-environment.rs rust/app/src/units/factory_environment.rs
cp rust/parity/factory-environment-patch-input.rs rust/app/src/units/factory_environment_patch_input.rs
cp rust/parity/factory-environment-patch-repositories.rs rust/app/src/units/factory_environment_patch_repositories.rs
cp rust/parity/factory-environment-patch-route.rs rust/app/src/units/factory_environment_patch_route.rs
cp rust/parity/factory-features.rs rust/app/src/units/factory_features.rs
cp rust/parity/factory-filter-options.rs rust/app/src/units/factory_filter_options.rs
cp rust/parity/factory-project-create.rs rust/app/src/units/factory_project_create.rs
cp rust/parity/factory-project-delete.rs rust/app/src/units/factory_project_delete.rs
cp rust/parity/factory-project-patch.rs rust/app/src/units/factory_project_patch.rs
cp rust/parity/factory-projects.rs rust/app/src/units/factory_projects.rs
cp rust/parity/factory-queue-health.rs rust/app/src/units/factory_queue_health.rs
cp rust/parity/factory-run-queue.rs rust/app/src/units/factory_run_queue.rs
cp rust/parity/factory-sandbox-env-input.rs rust/app/src/units/factory_sandbox_env_input.rs
cp rust/parity/factory-sandbox-env-read.rs rust/app/src/units/factory_sandbox_env_read.rs
cp rust/parity/factory-sandbox-env-routes.rs rust/app/src/units/factory_sandbox_env_routes.rs
cp rust/parity/factory-sandbox-env-store.rs rust/app/src/units/factory_sandbox_env_store.rs
cp rust/parity/factory-session-cards.rs rust/app/src/units/factory_session_cards.rs
cp rust/parity/factory-session-reads.rs rust/app/src/units/factory_session_reads.rs
cp rust/parity/factory-session-repository.rs rust/app/src/units/factory_session_repository.rs
cp rust/parity/factory-session-rows.rs rust/app/src/units/factory_session_rows.rs
cp rust/parity/factory-session-title.rs rust/app/src/units/factory_session_title.rs
cp rust/parity/factory-session-title-threads.rs rust/app/src/units/factory_session_title_threads.rs
cp rust/parity/factory-skill-catalog.rs rust/app/src/units/factory_skill_catalog.rs
cp rust/parity/factory-skill-originals.rs rust/app/src/units/factory_skill_originals.rs
cp rust/parity/factory-skill-overrides-read.rs rust/app/src/units/factory_skill_overrides_read.rs
cp rust/parity/factory-skill-overrides-write.rs rust/app/src/units/factory_skill_overrides_write.rs
cp rust/parity/factory-skill-write-routes.rs rust/app/src/units/factory_skill_write_routes.rs
cp rust/parity/factory-skill-write-validation.rs rust/app/src/units/factory_skill_write_validation.rs
cp rust/parity/factory-skill-yaml.rs rust/app/src/units/factory_skill_yaml.rs
cp -r rust/parity/factory-skill-originals-assets rust/app/src/units/
cp rust/parity/factory-feed-events.rs rust/app/src/units/factory_feed_events.rs
cp rust/parity/factory-health.rs rust/app/src/units/factory_health.rs
cp rust/parity/factory-http-snapshot.rs rust/app/src/units/factory_http_snapshot.rs
cp rust/parity/factory-intake-bindings.rs rust/app/src/units/factory_intake_bindings.rs
cp rust/parity/factory-intake-board-compile.rs rust/app/src/units/factory_intake_board_compile.rs
cp rust/parity/factory-intake-board-migrations.rs rust/app/src/units/factory_intake_board_migrations.rs
cp rust/parity/factory-intake-bootstrap.rs rust/app/src/units/factory_intake_bootstrap.rs
cp rust/parity/factory-intake-config.rs rust/app/src/units/factory_intake_config.rs
cp rust/parity/factory-intake-dry-run.rs rust/app/src/units/factory_intake_dry_run.rs
cp rust/parity/factory-intake-test.rs rust/app/src/units/factory_intake_test.rs
cp rust/parity/factory-intake-test-history.rs rust/app/src/units/factory_intake_test_history.rs
cp rust/parity/factory-intake-test-input.rs rust/app/src/units/factory_intake_test_input.rs
cp rust/parity/factory-intake-test-item.rs rust/app/src/units/factory_intake_test_item.rs
cp rust/parity/factory-intake-test-move.rs rust/app/src/units/factory_intake_test_move.rs
cp rust/parity/factory-intake-dry-sample.rs rust/app/src/units/factory_intake_dry_sample.rs
cp rust/parity/factory-intake-history.rs rust/app/src/units/factory_intake_history.rs
cp rust/parity/factory-intake-history-routes.rs rust/app/src/units/factory_intake_history_routes.rs
cp rust/parity/factory-intake-order-compare.rs rust/app/src/units/factory_intake_order_compare.rs
cp rust/parity/factory-intake-order-input.rs rust/app/src/units/factory_intake_order_input.rs
cp rust/parity/factory-intake-order-routes.rs rust/app/src/units/factory_intake_order_routes.rs
cp rust/parity/factory-intake-order-store.rs rust/app/src/units/factory_intake_order_store.rs
cp rust/parity/factory-intake-registry.rs rust/app/src/units/factory_intake_registry.rs
cp rust/parity/factory-intake-reroute-store.rs rust/app/src/units/factory_intake_reroute_store.rs
cp rust/parity/factory-intake-route-again.rs rust/app/src/units/factory_intake_route_again.rs
cp rust/parity/factory-intake-route-edit.rs rust/app/src/units/factory_intake_route_edit.rs
cp rust/parity/factory-intake-route-edit-input.rs rust/app/src/units/factory_intake_route_edit_input.rs
cp rust/parity/factory-intake-route-reorder.rs rust/app/src/units/factory_intake_route_reorder.rs
cp rust/parity/factory-intake-rules.rs rust/app/src/units/factory_intake_rules.rs
cp rust/parity/factory-intake-sample.rs rust/app/src/units/factory_intake_sample.rs
cp rust/parity/factory-js-text.rs rust/app/src/units/factory_js_text.rs
cp rust/parity/factory-metrics.rs rust/app/src/units/factory_metrics.rs
cp rust/parity/factory-metrics-route.rs rust/app/src/units/factory_metrics_route.rs
cp rust/parity/factory-metrics-storage.rs rust/app/src/units/factory_metrics_storage.rs
cp rust/parity/factory-route-dispatch-supervisor.rs rust/app/src/units/factory_route_dispatch_supervisor.rs
cp rust/parity/factory-stage-message.rs rust/app/src/units/factory_stage_message.rs
cp rust/parity/factory-starter-counts.rs rust/app/src/units/factory_starter_counts.rs
cp rust/parity/factory-work-item-create-route.rs rust/app/src/units/factory_work_item_create_route.rs
cp rust/parity/factory-work-item-create-source.rs rust/app/src/units/factory_work_item_create_source.rs
cp rust/parity/factory-work-item-create-store.rs rust/app/src/units/factory_work_item_create_store.rs
cp rust/parity/factory-work-item-delete.rs rust/app/src/units/factory_work_item_delete.rs
cp rust/parity/factory-work-item-delete-store.rs rust/app/src/units/factory_work_item_delete_store.rs
cp rust/parity/factory-work-item-parent.rs rust/app/src/units/factory_work_item_parent.rs
cp rust/parity/factory-work-item-patch-input.rs rust/app/src/units/factory_work_item_patch_input.rs
cp rust/parity/factory-work-item-patch-route.rs rust/app/src/units/factory_work_item_patch_route.rs
cp rust/parity/factory-work-item-patch-source.rs rust/app/src/units/factory_work_item_patch_source.rs
cp rust/parity/factory-work-item-patch-store.rs rust/app/src/units/factory_work_item_patch_store.rs
cp rust/parity/factory-work-item-reads.rs rust/app/src/units/factory_work_item_reads.rs
cp rust/parity/factory-work-item-starters.rs rust/app/src/units/factory_work_item_starters.rs
cp rust/parity/factory-work-item-transition.rs rust/app/src/units/factory_work_item_transition.rs
cp rust/parity/factory-work-item-transition-store.rs rust/app/src/units/factory_work_item_transition_store.rs
cp rust/parity/factory-work-item-wire.rs rust/app/src/units/factory_work_item_wire.rs
cp rust/parity/factory-work-item-working-pr.rs rust/app/src/units/factory_work_item_working_pr.rs
cp rust/parity/factory-router.rs rust/app/src/units/mod.rs
cargo build --manifest-path rust/app/Cargo.toml
candidate=${CARGO_TARGET_DIR:-$lab/rust/app/target}/debug/dev
rust-anything app record "$lab/health-replay" --name health --http --no-traps \
  --inputs "$lab/rust/parity/health-inputs.jsonl" --ready-timeout 30 \
  --db-reset "$reset" -- npm --prefix "$lab" run dev
rust-anything app replay "$lab/health-replay"
rust-anything app replay "$lab/health-replay" --build "$candidate" --json
rust-anything app replay "$lab" --build "$candidate" --json
```

The front door serves `GET` and `OPTIONS /health`; selected loopback reads for projects, audit history, environment, build history, queue thresholds, Overview, and intake; project settings `PATCH` requests; and the Dioxus distribution when `MASTRACODE_UI_DIST` is set. The board catalog supports stored custom boards and retired Review when it is still in use. Individual board definitions, project rules, and metrics have narrower native coverage. Explicit authorization and unported behavior, including custom-board metrics and environment reads that may update stored settings, still run through Node. This is not an app-lift pass.

### Populated Factory read comparison

Reset the disposable database, then start the original server with synthetic GitHub and GitLab token settings in the network-isolated lab. Set `SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab` for the candidate. Build the Rust parity runner and record while the original is running:

```sh
cargo build --locked --manifest-path rust/browser-parity/Cargo.toml --bin project-storage-parity
runner=rust/browser-parity/target/debug/project-storage-parity
"$runner" record 4127 project-snapshot.json
```

Stop the original before starting the candidate on port 4128. Keep the same database; do not run a reset between these commands:

```sh
RUST_ANYTHING_FALLBACK_LOG="$PWD/project-fallback.log" PORT=4128 "$candidate"
# In another shell in the same isolated namespace:
"$runner" diff 4128 project-snapshot.json project-fallback.log
```

All 43 populated responses matched byte for byte with no Node fallback. Cases cover organization-scoped projects and Local sandbox environments, repository order and build status, feature flags, queue thresholds and number formatting, Overview, intake configuration and bindings, and project intake-rule filters and validation. Overview cases include completed, reopened, canceled, and unrun cards, source attribution, WIP, dates, and the 366-day cap. Intake includes repeated parameters, the 128/129 Unicode character boundary, and rejection of inaccessible projects. These are read cases; a separate stale-environment-settings scenario matched through Node, including the storage update.

### Local project environment settings

With the populated disposable database and both servers stopped, compare the project environment reads and settings writes:

```bash
bash rust/parity/replay-environment-patch.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The candidate matched six environment reads and nine PATCH refusals without fallback. The live sequence also compares trimmed and cleared values, repository ordering and setup commands, and rollback when the project write fails. An explicit settings patch removes retired Local settings; a workspace-only patch leaves them unchanged in both the response and the database. Build triggers remain unavailable in the Local profile.

With the disposable database populated and both servers stopped, compare manual build requests, build history, and build details:

```bash
bash rust/parity/replay-build-history.sh "$lab" /path/to/native-rust-anything "$candidate"
```

All 17 cases matched without fallback or changes to stored build metadata. Scarlett's local sandbox cannot build templates: a project in the current organization returns `404 no_builds`, regardless of its stored build metadata or the POST body. Malformed, missing, and other-organization project IDs return `404 Project not found` first.

With the same populated database and both servers stopped, record the intake and static UI cases:

```bash
bash rust/parity/replay-native-http.sh "$lab" /path/to/native-rust-anything \
  "$candidate" /path/to/release/web/public
```

Rust Anything recorded and replayed all 16 cases against both servers with no candidate fallback. Cases include local and non-local origins, a deep SPA link, the current hashed loader, and API and health paths requested as HTML. A separate request compared the active Wasm asset byte for byte and verified MIME, immutable caching, and `Content-Length` on `HEAD`.

### Factory board catalog and stored definitions

With a fresh disposable database warmed by the original and `project-storage-fixtures.sql` loaded, stop the server and run this once inside the same isolated namespace:

```bash
bash rust/parity/replay-board-reads.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay covers populated Work and custom definitions, nested rule normalization, a project-created runner skill and an inaccessible runner skill, missing and invalid keys, inaccessible projects, and a retired Review board in the catalog. The two noncanonical project paths and the retired Review definition delegate.

For a catalog-only replay with cold and warm board registries, run:

```bash
bash rust/parity/replay-factory-intake-order.sh "$lab" /path/to/native-rust-anything "$candidate" --catalog
```

Eight cold and eight warm cases matched without fallback. The cold replay also verified persisted boards, phases, and migration markers. Cases cover sidebar ordering, an empty project that seeds Work, a project with only a custom board, Review with active or only terminal cards, legacy automation switches, and custom phase flow and diagnostics. The native Chromium Routing checks exercised the catalog, intake order, and route list against the real PostgreSQL lab, without intercepting those requests. Some diagnostics for invalid stored definitions still require the original.

`replay-board-create.sh` compares ordinary custom board creation on the original and Rust-only
servers. It checks the POST, immediate GET and catalog, project-scoped runner skills, durable phase
order and audit events, concurrent attempts at the same key, and rollback on an insert failure.
Review takeover and complex validation errors still require the original. Proxy comparison mode
continues to send all board writes to the original rather than sharing a native writer with Node.

`replay-board-delete.sh` checks delete refusals and compares successful ordinary custom board
removal against the original. It verifies phases and target routes are removed, explicit intake
order is pruned and derived order invalidated, a stale deletion still seeds missing defaults,
and the board and route audits identify what was removed. It also checks simultaneous deletes and
rollback on a late version write. Rust-only mode owns supported deletions; comparison mode leaves
every successful delete with the original. Review still requires the original.
`SCARLETT_PARITY_COLD_BOARD_DELETES=yes` opts comparison mode into native read-only refusals.
Without it, all comparison-mode board deletes use the original.

`replay-board-replace.sh` compares local custom board edits with the original. It checks
revision validation, unchanged definitions with equivalent defaults, occupied phases,
the updated board and catalog, concurrency, audits, and rollback. Work edits, Review
takeover, and some definition diagnostics still require the original.

`replay-board-reset.sh` compares Work's reset on the original and Rust-only servers. It
checks first-use seeding with Triage, the current Work default without Triage for new
projects, and revision and audit changes even when the definition is identical. It
also checks occupied phases, including cards implicitly on Work, and verifies that a
late storage failure preserves the board, phases, version, and audit history.

`replay-board-phases.sh` matched 18 requests with no Node fallback. It covers all four
sort orders, per-phase limits and windows, anchored positions, and related cards across
boards. It also checks conditional requests for both the default view and `cards=true`.
Search and filters, legacy placements, and nonlocal authorization still use the original.

### Whole-board and scoped work-item reads

With `project-storage-fixtures.sql` loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-work-item-scopes.sh "$lab" /path/to/native-rust-anything "$candidate"
```

This compares scoped responses from both servers, including card and work-item IDs, attached sources,
session holders and their one-hop relationships in board order, search by links or words, and the full
unstarted total alongside a limited page. A board without a stored version has no cursor and gets
a fresh ETag per read. Versioned boards keep their validator until a write or cache expiry; cursor
reads send changed cards, deleted IDs, and a checksum of the current board. The runner checks
ordering, conditional requests, decoded gzip, cursor boundaries, and stored changes. Legacy split
storage, Review projections, and unported card writes still use Node.

### Local Work card creation

With `project-storage-fixtures.sql` loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-work-item-create.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native-only candidate files source-less cards explicitly sent to Work's resting Intake phase. The replay compares refusals and successful responses, card numbering, parent links, and session ownership. It also compares the split rows, governed entry receipt and evaluation, board version changes, audit, and immediate board reads. Automatic filing and other board entry behavior still require the original.

For local GitHub and GitLab issues filed explicitly into Work Intake:

```bash
bash rust/parity/replay-factory-work-item-source.sh "$lab" /path/to/native-rust-anything "$candidate"
```

Repeat filing updates the existing card without moving it back to Intake. The replay checks issue facts, isolated source keys, attached-source preservation, audit, concurrent filing, and relation rollback without contacting either provider.

### Local resting work-item transitions

With the shipped server's schema initialized and the server stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-resting-transitions.sh "$lab" /path/to/native-rust-anything "$candidate"
```

Local human moves between allowed resting phases on one custom board can use the native-only server for split, source-less cards without active bindings, subscribers, or phase goals. The replay compares revision checks, request-key replays, same-phase disarming, stage history, audit, rollback, and feed invalidation against the shipped handler. The worker recovers queued stage messages that have no delivery target and drains a claimed message on shutdown. Decisions with a live recipient and other transition paths, including cross-board moves and phases that start or stop work, still require the original.

### Local work-item edits

With `project-storage-fixtures.sql` loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-work-item-patch.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native-only candidate serves loopback `PATCH /web/factory/work-items/:id` for split cards. The replay compares PostgreSQL effects and audits for refusals, title edits, description clearing, session merging, and metadata updates. Source cases cover GitHub and GitLab issues and pull requests, Jira, Linear, incident.io, Slack threads, and custom providers. They verify that edits preserve attached sources and unchanged source fields, and that a failed board write rolls back work and source updates. The replay also checks scoped parent links and cycle prevention, first assignment to Work and a custom board, stage history, and assignment conflicts. The feed checks compare live notifications and refreshed board validators, including silence for other projects, no-ops, and rollbacks. Nonlocal authorization, legacy placements, and feed delivery from other writers or processes are outside this replay.

### Local work-item deletion

With `project-storage-fixtures.sql` loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-work-item-delete.sh "$lab" "$candidate"
```

The native-only candidate serves loopback `DELETE /web/factory/work-items/:id` for split cards. The replay compares refusals, rollback, child placement, source and rule-state cleanup, audit, and board feeds. A card still stored in the legacy table, or a deletion that would rewrite a legacy Review child's placement, needs the original.

### Local working pull request selection

With `project-storage-fixtures.sql` loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-working-pull-request.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The candidate matched 12 refusal responses with no fallback. The live comparison checks that selecting an attached PR clears the old head, preserves other card data and sources, and advances the card revision once. Repeating the selection audits the request without changing the card or board version; concurrent updates with the same revision yield one success and one conflict. Legacy placements and hosted authorization still require the original.

### Factory run queue

With `project-storage-fixtures.sql` loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-run-queue.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The installed Factory and Rust matched all eight cases without normalization. The candidate ran with no Node process or Node on `PATH` and handled all eight without fallback. The populated cases compare active and expired leases, not-yet-available work, tenant and card scoping, interactive-before-automated order, and the 50-row limit with uncapped totals. The runner blocks the original dispatcher from claiming only the synthetic rows, then removes its fixtures.

The run queue route uses the quiescent fixture's server-local capacity. This does not replace live dispatcher slot accounting. Setting `SCARLETT_PARITY_NATIVE_ONLY=yes` prevents the lab front door from launching the original and returns `501` for a request that would otherwise fall back.

### Factory decision list

With `project-storage-fixtures.sql` loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-decision-list.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The shipped Factory and Rust matched all 16 cases without normalization. The candidate served them in native-only mode with zero fallback. The replay covers status filters, default and capped pages, equal timestamps, cursor validation and millisecond rounding, failed decision summaries, and refusal for foreign and malformed project IDs. It exercises reads on a migrated, seeded Work board, not legacy Review projections.

### Factory decision dismissal

With `project-storage-fixtures.sql` loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-decision-dismiss.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native-only candidate matched six refusal recordings without fallback. The ordered replay also compared linked and unlinked decision responses, repeated dismissals, concurrent requests with one winner, and audit and receipt rows in PostgreSQL. Forced receipt deletion failure rolled back the dismissal. This covers persisted proposals in migrated Work projects under loopback auth.

### Factory decision approval and retry

With the same disposable database and the shipped app stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-decision-actions.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native-only replay compares 11 refusals, including attempts to retry stale or missing cards. Live requests compare linked and unlinked approvals, card arming, valid retries, a same-evaluation transition that keeps a retry eligible, and rollback if a receipt or card write fails. A fixture blocks dispatcher claims: the replay covers the HTTP and persisted decision changes, not execution of an approved run.

### Manual run preflight

With `project-storage-fixtures.sql` loaded and the shipped app stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-manual-run-preflight.sh "$lab" /path/to/native-rust-anything "$candidate"
```

This replay compares loopback project and input validation, source provider selection, session ownership, repository conflicts, and the refusal to run untrusted work in an existing shared-memory session. It checks that refusals leave cards, threads, sessions, bindings, and pending starts unchanged. Review-phase checks are native only when the board registry is already prepared. A start that passes preflight still needs the original controller.

### Factory work-item starters

With the disposable project fixture loaded and the shipped app stopped:

```bash
bash rust/parity/replay-factory-work-item-starters.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native-only replay compares starter counts for migrated Work projects, including cards waiting for triage or a decision, the age of the oldest review, stale reviews, current-head verdicts, bug labels, sweep ties, and failures inside the newest 50 decisions. It also checks project scoping and ignored query parameters. Unmigrated boards and nonlocal authorization still use the original.

### Factory intake history

With the project fixture loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-intake-history.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The loopback routes show unresolved arrivals oldest first and summarize card-move rules skipped in the last 30 days. The replay checks cursor paging, request refusals, tenant and project isolation, and rule counts across the database page boundary, with Node absent from the candidate's `PATH`. Nonlocal authorization is not covered.

To check **Route Again** refusals in the same lab:

```bash
bash rust/parity/replay-factory-intake-route-again.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native loopback route rejects a missing or already-filed decision and reports the boards checked when no current rule takes the arrival, even with route-list forced. A matched arrival still needs the original dispatcher; this candidate does not claim it was queued or filed.

### Factory intake order

With `project-storage-fixtures.sql` loaded and the original stopped, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-intake-order.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay compares 24 loopback GET responses in native-only mode with no Node on the candidate's `PATH`. It covers the legacy, project, and forced evaluators, new-board placement, the 200-item comparison sample, and project isolation. It also compares persisted boards, migration markers, default routes, and intake order from a reset fixture.

The same runner compares the local intake route list against cold and warm storage. It checks board filters, custom and retired boards, cross-board moves, malformed data outside the filtered board, and target warnings. The cold comparison ignores generated route IDs and timestamps and compares persisted bootstrap state; the warm comparison keeps exact responses.

The isolated `e3100000-*` fixture is reset before each cold comparison and remains in the disposable database for inspection.

For local updates in the same lab:

```bash
bash rust/parity/replay-factory-intake-order-write.sh "$lab" /path/to/native-rust-anything "$candidate"
```

Nineteen PUT responses matched with zero fallback. The replay checks that edits name every available board once, including retired Review while it has active cards. It also verifies forced evaluator precedence, persisted order and audit metadata, and that rejected permutations or unchanged evaluators do not create audit rows. Chromium used **Save order** and showed the persisted ordering after reload. Nonlocal authorization, comparison-mode writes, and projects with legacy storage awaiting a split still use the original.

To check rule reordering in the same lab:

```bash
bash rust/parity/replay-factory-intake-route-reorder.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native-only candidate matched 19 recorded responses. A separate comparison with PostgreSQL checked that board-scoped reorders keep the original slots and leave other boards alone, while project-wide reorders fill consecutive positions. Unchanged rules keep their revision and timestamp; cached derived board order is cleared, explicit order stays, and a stale rule set is refused without a write or audit. Chromium used **Check earlier** on a rule and showed its new position after reload. Nonlocal authorization, comparison-mode writes, and legacy storage awaiting a split still use the original.

To check opening and editing a single rule in the same lab:

```bash
bash rust/parity/replay-factory-intake-route-edit.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native-only candidate matched 56 stored-rule reads and edit refusals, including project scope, validation of nested conditions, revision conflicts, and the forced evaluator. Successful edits were compared against the original in PostgreSQL: they keep their place, preserve unedited fields, clear cached derived order, and record an audit entry. Chromium changed a rule's name, events, and enabled state and showed the saved values after reload.

To check rule creation in the same lab:

```bash
bash rust/parity/replay-factory-intake-route-create.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay compares exact refusals and successful creates against the original. It checks cold bootstrap, moves-only rules and legacy flags, the per-board limit, storage and audit effects, and how rules are placed before catch-alls when every arrival kind is covered. Chromium creates a rule through the native route and finds it after reload.

To check rule deletion in the same lab:

```bash
bash rust/parity/replay-factory-intake-route-delete.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay checks that deleting a rule leaves other positions and revisions alone, preserves saved board order, and rejects stale revisions even when a rule changes while the delete is waiting. A missing rule on a new project does not create default rules. Chromium uses **Delete rule** and verifies the rule stays gone after reload. Nonlocal authorization, comparison-mode writes, and legacy storage awaiting a split still use the original.

### Factory intake reroute

In the same lab:

```bash
bash rust/parity/replay-factory-intake-reroute.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The preview counts cards without moving them. It distinguishes saved and forced evaluators, includes cards older than the 200-card order sample, and leaves worked cards and cards without a matching rule alone. The apply replay checks placement at the destination's initial phase, a revision conflict after planning, unchanged source data, selective decision and receipt retirement, audit summaries, and a native feed notification. Nonlocal authorization, comparison-mode writes, and legacy storage awaiting a split still use the original.

### Factory intake dry run

In the disposable lab:

```bash
bash rust/parity/replay-factory-intake-dry-run.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay compares saved and draft results against the original with Node off the candidate's `PATH`. It covers the 200-item limit, stable ties, duplicate source keys, the 30-day filing counts, draft refusals, and closed-issue facts scoped to the project. Dry runs don't save drafts, file cards, or log intake decisions or audits. On first use, the original seeds default rules and caches the derived board order; the cold-project replay compares those initialization effects separately.

### Factory intake test

In the disposable lab without configured source-control providers:

```bash
bash rust/parity/replay-factory-intake-dry-run.sh "$lab" /path/to/native-rust-anything "$candidate" test
```

The replay compares the full arrival trace for a saved card or intake decision, including URL matches through attached sources, draft rules, and current placement. It also compares the trial-event trace and recent card-event history, including update folding, receipts, and unread bursts beyond 200 decisions. It checks that the test does not save drafts, change cards, or write decisions or audits. Fresh URL lookups through configured providers still require the original; the native-only candidate does not fetch them.

### Absent integration status

Inside the disposable lab without Linear, Jira, or Slack registered, run:

```bash
bash rust/parity/replay-disabled-integrations.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The runner compares six loopback GETs in native-only mode, checks that five excluded requests reach the original in comparison mode, and uses direct HTTP for the two non-loopback `Host` cases. The candidate enables these native routes only with `SCARLETT_PARITY_ABSENT_INTEGRATION_STATUS=yes`; a configured integration is not covered by this profile.

### Sandbox environment variables

With a fresh disposable database running and no other server using it, run inside the isolated lab:

```bash
bash rust/parity/replay-factory-sandbox-envs.sh "$lab" "$lab" /path/to/native-rust-anything "$candidate"
```

The shipped Factory and the Node-free front door matched 21 metadata reads and request refusals with zero fallback. A separate lifecycle compares successful create, replacement, applicability changes, and deletion in PostgreSQL. It checks metadata-only responses, `Cache-Control: no-store`, both revision tokens, and local audit events. The original decrypts the Rust-written values. A forced revision write failure rolls back the variable without recording a success event. Without a credential key, the native route refuses PUT and PATCH before reading a body.

Writes are enabled only in the isolated native-only profile with `SCARLETT_PARITY_COLD_SANDBOX_ENVS=yes`. The proof does not cover live workspace refresh, cross-replica cache invalidation, nonlocal authorization, or provider-backed build callbacks. Node remains authoritative outside the lab.

### Factory attention receipts

With the project fixture loaded and no other server running, run in the isolated lab:

```bash
bash rust/parity/replay-attention-receipts.sh "$lab" /path/to/native-rust-anything "$candidate"
```

Rust Anything matched nine stable cases with zero fallback in native-only mode. A separate ordered run checks 18 requests and PostgreSQL snapshots per runtime, including preserved read and archive timestamps, stale-decision refusals, and isolation between users and organizations. The two delegated cases (parked agent and uppercase project ID) remain outside the native slice.

### Factory attention read-all

With the project fixture and original schema already loaded, stop the original and run inside the same disposable namespace:

```bash
bash rust/parity/replay-factory-attention-bulk.sh "$lab" /path/to/native-rust-anything "$candidate"
```

All 16 requests matched in native-only Rust Anything replay with zero fallback. The ordered replay also compares PostgreSQL snapshots after each call, including the two-request drain over 260 failed decisions, receipt preservation, completed-at versus updated-at pagination, and project and user isolation. It covers persisted decisions, not live parked agents. In comparison mode a request that includes the live parked-agent provider still uses Node.

### Factory attention list

With the original schema initialized and no server running, use a dedicated disposable lab database:

```bash
bash rust/parity/replay-factory-attention-list.sh "$lab" /path/to/native-rust-anything "$candidate"
```

Rust Anything matched all 60 requests with zero fallback. The replay covers mixed decision kinds, cursor walks, open/unread/archived receipts, validation, and linked-card title searches, including a query cut at a UTF-16 surrogate boundary. It also exercises rows whose display timestamp differs from their storage sort timestamp.

This route is native only for local requests in the quiescent native-only profile. It reads persisted decisions and receipts; its parked-agent summary is empty. Live parked sessions, nonlocal auth, and legacy storage migration are not verified.

### Factory skill catalog

With the original schema and project storage fixtures loaded, run in the disposable namespace with no other server running:

```bash
bash rust/parity/replay-factory-skill-catalog.sh "$lab" /path/to/native-rust-anything "$candidate"
```

All 18 local catalog requests matched with zero fallback in native-only mode. They cover Scarlett's 97 folder skills and nine bundled skills, built-in edits, project-created skills, shadowed and orphaned entries, and project and organization isolation.

Nonlocal auth and parser-specific cases such as malformed YAML, aliases, and explicit tags still use the original in comparison mode.

### Factory skill mutations

Warm a fresh disposable database, load `project-storage-fixtures.sql`, and stop the original. Run inside the isolated namespace:

```bash
bash rust/parity/replay-factory-skill-writes.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The local native-only candidate matched ten invalid or missing-request cases without fallback. The ordered replay also compares create, edit, and revert responses and their PostgreSQL effects. It checks original content hashes, replacement of orphaned overrides, a single winner for concurrent creates, serialized revisions for concurrent saves, and rollback on a revision failure. An audit sink failure leaves the committed override intact on both servers.

The runner tests that an unsupported malformed YAML document leaves the native database unchanged. Its diagnostic still differs from the original: native-only mode returns `501`, while the original reports the parser error. Nonlocal authorization and runtime invocation are not covered by these routes.

### Audit history and stored transcripts

Warm a fresh disposable database as above, using only a synthetic `GITLAB_ACCESS_TOKEN`, loopback `GITLAB_BASE_URL`, and `SCARLETT_PARITY_SOURCE_CONTROL=gitlab`. Do not create or run live sessions. Stop the warm-up server after loading the project fixture. Load the following fixtures in order and opt into the cold transcript read **only** for this replay:

```bash
for fixture in transcript audit session-storage; do
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$lab/rust/parity/$fixture-fixtures.sql"
done
export SCARLETT_PARITY_COLD_SESSIONS=yes
for group in audit-read session-reads session-delegation; do
  recording=$(mktemp -d "$lab/$group-replay.XXXXXX")
  rust-anything app record "$recording" --name "$group" --http --no-traps \
    --inputs "$lab/rust/parity/$group-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 30 -- npm --prefix "$lab" run dev
  rust-anything app replay "$recording"
  rust-anything app replay "$recording" --build "$candidate" --json
done
unset SCARLETT_PARITY_COLD_SESSIONS
```

Both servers matched all 22 audit cases: 20 native, with two delegated for cursor encodings accepted only by the original. The cases traverse a page boundary between events with the same timestamp, combine action filters, resolve stored actor names, and exclude other organizations' events.

All 21 stored transcript cases matched without fallback. The cases distinguish database page membership from message display ordering, include messages on the wrong resource, and check private GitHub and other-organization GitLab sessions. In the separate delegation replay, 13/13 responses matched and 12 went through Node. Rust Anything did not send the requested nonlocal `Host`; a direct HTTP comparison verified that a nonlocal `Host` and a missing cold opt-in each delegate and match the original. This does not port live sessions, non-text messages, or other transcript query shapes.

### Project session sidebar

With the original stopped, start the disposable PostgreSQL database already warmed by the original and populated by `project-storage-fixtures.sql`. Use the synthetic GitHub and GitLab configuration (`SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab`) and the same isolated namespace:

```bash
bash rust/parity/replay-session-rows.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay covers sort and grouping order, owner and source visibility, pins and deep-open windows, query limits, and exact response bytes and cache validators. Rust handles only the explicitly opted-in, quiescent view of unattached sessions. Requests involving card attachments or follows, noncanonical project IDs, or configurations without the cold opt-in use Node. Do not enable the opt-in for live runs or parked sessions.

For activity, run `replay-session-activity.sh` with the same arguments; the runner uses a GitHub-only profile with no provider credentials. The quiescent profile also counts visible card sessions awaiting a person after a proposal or failure. The replay checks the activity JSON and cache validator without Node fallback. Running and parked sessions still require the original controller.

### Manual session titles

With the original stopped and the disposable database warmed and loaded with `project-storage-fixtures.sql`, run inside the isolated namespace:

```bash
bash rust/parity/replay-session-title.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay compares manual title responses and checks that the selected conversation keeps its metadata, is pinned against automatic renaming, and gets the same title as the session sidebar. Rust accepts these writes only with the cold-session opt-in in native-only mode. Live sessions, hosted authorization, and model-generated titles still use the original.

### Factory automation-run ingress

With the disposable PostgreSQL schema and original packages prepared, run:

```bash
bash rust/parity/replay-automation-runs.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native-only profile accepts local automation requests for seeded Work cards. The replay checks validation, idempotent enqueue, collision and stale responses, and the accepted request's pending decision and audit. Enqueue is not skill execution; the live dispatcher and hosted authorization still require the original.

### Local session repository

In the isolated lab with the original stopped and `project-storage-fixtures.sql` loaded:

```bash
bash rust/parity/replay-session-repository.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay covers board-card identity, origin metadata, Linear mapping, duplicate links, selecting the first environment repository for a card that names none, and refusing conflicting providers. Legacy cards that need migration, ties with unspecified storage order, and nonlocal requests still delegate.

### Local project creation

With the original stopped and `project-storage-fixtures.sql` loaded in the isolated lab:

```bash
bash rust/parity/replay-project-create.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay matched 12 refusal responses without fallback and compared project creation, immediate reads, and PostgreSQL state against the original. A new project starts with Work without Triage and explicit intake ordering. If the intake setting fails to save, creation rolls back. If a Work phase fails to save, the project stays created without a partial board.

### Local project deletion

In the isolated lab with the original stopped and `project-storage-fixtures.sql` loaded:

```bash
bash rust/parity/replay-project-delete.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay compares the empty 204 response, subsequent reads and repeat deletes, and the final PostgreSQL rows for linked and unlinked projects. A late project-delete failure rolls back intake release but keeps the earlier repository-link cleanup, as in the original. Native deletion requires the quiescent, native-only lab with `SCARLETT_PARITY_COLD_PROJECT_DELETES=yes`; live session retirement still uses the original.

### Project settings writes

On the warmed disposable database with both servers stopped, run Rust Anything with the reset and dump hooks. They compare stored settings, preserve unrelated fields, and check the number and freshness of writes as well as the HTTP response.

```bash
mkdir -p "$lab/project-patch-replay"
hooks="$lab/rust/parity/project-patch-effects.sh"
rust-anything app record "$lab/project-patch-replay" --name project-patch --http --no-traps \
  --inputs "$lab/rust/parity/project-patch-inputs.jsonl" --ready-timeout 30 \
  --db-reset "bash '$hooks' reset" --db-dump "bash '$hooks' dump" \
  -- npm --prefix "$lab" run dev
rust-anything app replay "$lab/project-patch-replay"
rust-anything app replay "$lab/project-patch-replay" --build "$candidate" --json
```

All 22 cases matched with zero fallback. They cover validation and persistence of model scope, pack contents and defaults, legacy fields, and name and description. A separate authorization replay verifies that a requested foreign organization cannot read or modify local project settings.

## Stateful Factory lifecycle

The stateful scenario is separate from the one-request-at-a-time HTTP recording. It follows the project's and card's server-assigned IDs and advances the revision rather than comparing generated UUIDs. On a fresh reset in the same isolated lab, start the selected server on a free local port:

```sh
sh -ec "$reset"
PORT=4127 npm run dev
```

Once `/health` answers, run the scenario from a second shell **in that same namespace**, with the same disposable database settings:

```sh
node rust/parity/work-item-lifecycle.mjs 4127
```

To check the experimental front door, stop the original, reset again, and start `PORT=4127 rust/app/target/debug/dev` in its place. The scenario passed against both builds: it found the newly created project in the collection response and compared every field, read the seeded Work board, created an intake card, saw an initial SSE ping, canceled the card, and confirmed stale and illegal moves returned `409` and `422` without changing the saved stage or revision. This does not cover long-lived feed updates or make those routes native.

## Dioxus browser acceptance

Build the client and the Rust ChromeDriver runner outside the network-isolated namespace. The runner expects Chromium and ChromeDriver at `/usr/bin/chromium` and `/usr/bin/chromedriver`.

```sh
(cd rust/web && dx build --platform web --release --locked)
cargo build --locked --manifest-path rust/browser-parity/Cargo.toml --bin browser-parity
```

Keep the Dioxus `release/web/public` build output outside the original source copy so Rust Anything does not count generated Wasm loader JavaScript as an original export. In the isolated namespace, set `MASTRACODE_UI_DIST` to that build output's absolute path, reset the database and start the guarded front door with `PORT=4127`. The front door still starts Node for APIs not yet ported. Run `browser-parity 4127 card-editor.png` in the same namespace using the Rust binary built above.

The browser scenario exercises the real Wasm asset, onboarding, live board updates over SSE, card filtering and editing, stage history after a move and reload, board creation and settings, intake rule editing and rule/board order persistence, overview range filtering, session filtering and transcript pagination. The transcript fixture supplies 102 timestamped messages and a separate empty thread. For linked repository inventory and switching between existing factories, run `browser-parity 4128 --repositories-fixture` on the populated database after the [Factory read comparison](#populated-factory-read-comparison), with the same synthetic integration settings and `MASTRACODE_UI_DIST`. That scenario also checks the inventory's narrow layout in Chromium. Neither scenario exercises live provider calls or agent runs.

Chromium also verified revision-checked board deletion, duplicate pack and model validation, model reorder and thinking levels, pack rename and default persistence, removal of the current default, and model-scope changes. Model settings writes use native project settings; board deletion still uses the original backend.
