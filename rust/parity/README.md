# Rust Anything parity runs

The legacy reroute replay uses the committed original JSON and schema fixtures directly. Its live Node-based fixture regeneration has been retired; this replay still checks the Rust implementation against the preserved original receipts, but no longer refreshes or verifies them against a live Factory reference.

The approval capture driver has also been retired. `bash rust/parity/replay-controller-approval.sh` runs the retained Rust decision replay against `factory-controller-approval-original.json`. It covers the recorded pending, unknown, suspension and not-pending decisions. It does not recreate the former live session, stream, tool-call and restart differential, and it cannot refresh the original receipt.

The controller-mode capture driver has also been retired. `bash rust/parity/replay-controller-mode.sh` runs a disposable-database Rust replay against `factory-controller-mode-original.json`; the full suite reuses its prebuilt app test binary through `UNITS_TEST`. The replay checks every recorded HTTP status and body text, state before and after the successful and rejected switches, the streamed mode event and the persisted thread row. It uses the request inputs established by the retired capture driver. It no longer refreshes the receipt or compares against a live Factory reference.

The controller thread-rename capture driver has also been retired. `bash rust/parity/replay-controller-thread-rename.sh` runs the retained receipt replay through the Rust controller front door. It checks all 29 recorded requests, including status, content type and raw body, all seven captured stream events, and all six captured thread-row snapshots. The request inputs are taken from the retired capture driver; the replay does not refresh the fixture or compare against a newly running Factory.

The controller thread-delete capture driver has also been retired. `bash rust/parity/replay-controller-thread-delete.sh` runs the retained receipts through the Rust controller front door with disposable PostgreSQL. It checks 16 of the 17 recorded HTTP request receipts, both captured three-frame stream prefixes, and the captured before/after thread, message, state and vector snapshots. It also checks active-thread deletion and re-delete behavior. The captured active-message POST remains in the fixture but is not replayed because the former live differential excluded that request. The captured empty-thread request has no Origin or query; separate receipts cover foreign Origin and removed `sessionScope` only for nonempty thread IDs, so the combined empty-path cases have no original evidence. The replay no longer refreshes receipts or compares against a live Factory.

Use a disposable copy of Scarlett with installed dependencies, no `.env*` files, and no credentials. Rust Anything runs the real app. Run the server, recorder, and disposable PostgreSQL (with `pgvector` installed) together in a network namespace with only loopback and a clean environment. Keep the repository and database on the writable scratch mount and use an empty `HOME`; do not mount the real service's database, sandbox, GitHub/JJ state, or sockets into the lab.

On Linux, the full suite, standalone replay scripts, Factory oracle runners,
and worker and UI smoke runners automatically use
[Target Reaper scratch](https://github.com/lprior-repo/target-reaper/blob/main/docs/automation.md#linux-capped-scratch-for-heavy-jobs).
Run the commands below directly; no wrapper prefix is needed. Install the
launcher at `~/.local/bin/target-reaper-scratch`, or point
`TARGET_REAPER_SCRATCH_LAUNCHER` at its installed path. If it cannot run, the
job does not fall back to uncapped storage.

Temporary logs, recordings, database data and build intermediates disappear
on exit. The suite keeps `summary.tsv`; worker recordings, webhook evidence,
and the UI gap report are kept at the printed evidence paths. Explicit output
paths are still honored. If a replay needs a disposable database or a built
candidate, prepare those inputs as documented below; the launcher does not
substitute them. If you prepare your own Bubblewrap lab, launch it through
`target-reaper-scratch run --` and pass the scratch `TMPDIR` and
`TARGET_REAPER_RUN_ROOT` through the lab's clean environment.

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

Observed: 289/289 exact recorded matches, 50 fresh and 50 perturbed inputs matched, and every gate check passed. The measured per-call costs were about 10 ns in TypeScript and 396 ns in Rust **through N-API**. The merge worker now calls the Rust predicate directly (the TypeScript merge worker, which used the TypeScript predicate, was removed in the cutover). The Rust predicate forbids unsafe code; the generated N-API adapter contains the five documented unsafe uses checked by the gate. JS strings with lone surrogates cannot travel through this adapter, so the scaffold is not a drop-in for arbitrary JavaScript values.

## Merge worker

Both worker runners read the reference sources from the checkout when present and retrieve missing sources from Git at `049d691^` by default. The checkout needs that history. Set `PARITY_ORACLE_REV` to select another reference commit. The replay inputs always come from the current checkout.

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

This is CLI replay evidence, not a Rust Anything unit gate or a live cutover. Live Factory/Dolt and all JavaScript date and text-boundary cases are not covered. The shipped workers are now the Rust binaries; the original TypeScript scripts were removed in the cutover and remain available only in git history (`84cdf9e`) as the oracle for these replays. Request-for-request parity is additionally pinned by `rust/velvet-feeder-rs/tests/feeder_parity.rs` and `rust/velvet-merge-rs/tests/merge_parity.rs`, whose fixtures were recorded from that original.

## Bounded worker service loops

Build the unmodified Rust workers as shown above and pass their binaries, the Rust `worker-service-parity` harness from `rust/parity-harness-rs`, and the real Node executable:

```sh
bash rust/parity/run-worker-service.sh /path/to/node \
  rust/velvet-merge-rs/target/debug/velvet-merge \
  rust/velvet-feeder-rs/target/debug/velvet-feeder \
  rust/parity-harness-rs/target/debug/worker-service-parity
```

The removed TypeScript workers are staged from git history (`049d691^`; set `PARITY_ORACLE_REV` to use another commit). This checks immediate execution and idle SIGTERM with both the original TypeScript and the Rust binaries. Merge checks local gate effects, red-main deferral, and a restart that reads the saved key without running the gates again. During an active gate, SIGTERM to only the worker leaves its gate processes alive until fixture cleanup. SIGTERM to the worker's process group stops and reaps the worker and both gate processes. Neither signal case changes remote refs, saves state, or records a completed gate.

Feeder checks state persistence across its immediate pass and restart when Factory is unavailable. Separate namespaces keep Node inaccessible for the native processes. This does not exercise real systemd units, the full two- or five-minute cadence, or live providers.

The service check also omits `FACTORY_URL`: merge must reach the listener on `127.0.0.1:4111` and complete both local gates, and feeder must request the model catalog there once per start and preserve state after a `503`. These startup checks also run against the older lane-based TypeScript scripts; they do not establish full feeder dispatch parity between baseline versions.

## HTTP baseline

Inside the isolated namespace, initialize a fresh PostgreSQL cluster and have it listen on `127.0.0.1:55451`, with a test-only `factory` role allowed to create databases. Set the following **synthetic** configuration there, not in your shell profile or Scarlett's production config:

```sh
export PGHOST=127.0.0.1 PGPORT=55451 PGUSER=factory
export DATABASE_URL=postgres://factory:factory@127.0.0.1:55451/scarlett_rust_parity
export FACTORY_CREDENTIAL_ENCRYPTION_KEY=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=
export FACTORY_STATE_SECRET=scarlett-isolated-recording
export SCARLETT_PARITY_DISPOSABLE_DB=yes
```

The reset drops and recreates only `scarlett_rust_parity` and refuses to run without the exact opt-in and test URL above. The saved `rust/app-cases/rust-anything.json` invokes it on replay. Leave replay's `PORT` available for the tool to set.

```sh
reset='test "$SCARLETT_PARITY_DISPOSABLE_DB" = yes && test "$DATABASE_URL" = postgres://factory:factory@127.0.0.1:55451/scarlett_rust_parity && dropdb --if-exists -h 127.0.0.1 -p 55451 -U factory scarlett_rust_parity && createdb -h 127.0.0.1 -p 55451 -U factory scarlett_rust_parity'
# Re-record only when deliberately refreshing the baseline.
rust-anything app record . --name scarlett --http --inputs rust/parity/http-inputs.jsonl \
  --ready-timeout 30 --db-reset "$reset" -- npm run dev
rust-anything app replay .
```

For the original forwarding-only experiment, both original and proxy passed 128/128 cases (seven named requests and 121 generated cases); the proxy served none without Node. These were startup, read, and rejection cases against an empty database. They did not prove state changes, outbound effects, authenticated sessions, or streaming. The forwarding-only proxy is superseded by the candidate below. `app lift` refused that experiment: no unit was wired. `obligations --check` also reported 68 uncovered items and six unattested inventory families at that checkpoint.

## Native HTTP experiment

Build the loopback server on Linux. Serving UI assets also requires `openat2`. The binary never starts Node. Unsupported requests return HTTP 501 with `native_route_unavailable`. The comparison scripts start the shipped original separately in a disposable lab.

```sh
lab=$PWD
mkdir -p "$lab/health-replay"
cargo build --locked --manifest-path rust/app/Cargo.toml
candidate=${CARGO_TARGET_DIR:-$lab/rust/app/target}/debug/dev
rust-anything app record "$lab/health-replay" --name health --http --no-traps \
  --inputs "$lab/rust/parity/health-inputs.jsonl" --ready-timeout 30 \
  --db-reset "$reset" -- npm --prefix "$lab" run dev
rust-anything app replay "$lab/health-replay"
rust-anything app replay "$lab/health-replay" --build "$candidate" --json
rust-anything app replay "$lab" --build "$candidate" --json
```

For a lift run, provide a second isolated PostgreSQL cluster on port 54339 for workflow tests. Create `scarlett_pg_workflow_test` there with the disposable `factory` role. Keep `DATABASE_URL` on port 55451 for the recorded HTTP reset. The sandbox tests need absolute toolchain paths.

```sh
export SCARLETT_PG_WORKFLOW_DISPOSABLE_DB=yes SCARLETT_PARITY_PG_PORT=54339
export SCARLETT_PG_WORKFLOW_TEST_URL=postgres://factory:factory@127.0.0.1:54339/scarlett_pg_workflow_test
export SCARLETT_CARGO="$(rustup which cargo)" SCARLETT_RUSTC="$(rustup which rustc)"
```

Use the synthetic integration settings and fixture servers from the [replay script](run-rust-anything-app-replay.sh) for the recorded HTTP cases.

### Full path turn replay

The native controller accepts a message, streams model events, waits for tool approval, and writes a transcript to PostgreSQL. The two local replays use a scripted OpenAI-compatible endpoint and a synthetic key. They run the server with an empty home directory, dotenv loading disabled, and only `kill` on its executable search path. They require PostgreSQL tools and jq. The approved case also requires Bubblewrap, Rustup, and the pinned Rust toolchain.

```bash
export CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --manifest-path rust/app/Cargo.toml
cargo build --locked --manifest-path rust/replay-runner-rs/Cargo.toml
cargo build --locked --manifest-path rust/loopback-model-rs/Cargo.toml --example serve
bash rust/parity/run-slice-02-replay.sh
bash rust/parity/run-slice-03-approved-tool.sh
```

Slice 02 refuses the tool call. Slice 03 approves it, runs a Cargo test inside a temporary sandbox, and checks for both the test result and the follow-up answer. Both scripts compare durable rows and the transcript API after restarting the app. Each prints a path to its JSON report. Use `SCARLETT_NATIVE_BINARY` to test a release binary, or set `KEEP=1` and `MASTRACODE_UI_DIST` for a browser check.

### Queued Factory turn

After building the binaries above, run `bash rust/parity/run-dispatch-turn.sh`. The script creates a disposable database, project and Work card, submits an automation request twice with the same request ID, and checks that one decision leads to one pending start. It approves the proposal, waits for the exact fixture tool call on the controller stream, approves the locked Cargo test, and compares the persisted transcript before and after a server restart. The decision stays pending while the provider runs. A final follow-up uses an unavailable endpoint on the disposable server and checks that all five failed attempts close and that the decision records `run_failed`. The script then removes the link to the originating kickoff and checks that the stream denies access.

To replace the scripted responses with real local inference, supply the URL of an OpenAI-compatible loopback server and the name of a loaded tool-capable model. The script uses a synthetic key and a temporary Cargo workspace.

```bash
SCARLETT_TURN_PROVIDER_URL=http://127.0.0.1:11001/v1 \
SCARLETT_TURN_MODEL=qwen4-35b-a3b bash rust/parity/run-dispatch-turn.sh
```

### Working phases and repository checkouts

Run `bash rust/parity/run-dispatch-turn.sh --progression` for a local Work card moving from Intake to Planning and then Done. A human requests the first move. The server queues the phase's skill, waits for consent, and streams the run. The model requests `run_cargo_check` and `factory_report_outcome`. The lab approves only the expected calls. The card moves after a successful run, and the old binding is revoked. A replay after restart must return the original transition receipt. Both the scripted model and the loopback inference configuration above work with this option. The test disables both parity switches on the server.

Run `bash rust/parity/run-dispatch-turn.sh --beads` to exercise the same lifecycle with a synthetic Beads issue as the card's origin. This variant sends the feeder's filing shape directly to the API and supports live loopback inference. It does not start the feeder or contact a Beads repository.

Two scripted variants cover other outcomes. `--handoff` reports `advance` and checks that Building has exactly one pending approval for `factory-build`. `--failed-outcome` fails the provider after reporting Done, then completes a retry without a report. The card must stay in Planning. All modes test database readiness and use a disposable project with a synthetic repository link. The lab breaks the source workspace after creating a bare Git mirror so that only the pinned checkout compiles.

Set `SCARLETT_TURN_PROVIDER_URL` and `SCARLETT_TURN_MODEL` to enable dispatch and direct turns. Set `SCARLETT_TURN_PROVIDER_KEY` for an authenticated provider. Enable this only for a database whose pending local work you intend to execute. The provider receives the prompt and conversation history.

For Cargo tools, set `SCARLETT_CARGO` and `SCARLETT_RUSTC` to absolute toolchain executables and configure a dedicated `SCARLETT_SANDBOX_WORKTREE`. The native systemd service supplies a private `SCARLETT_SANDBOX_TEMP` under the user runtime directory. Systemd removes it when the service stops. For manual launches or an override in `native.env`, supply and clean up your own dedicated scratch directory. The sandbox requires `/usr/bin/bwrap`, `/usr/bin/prlimit`, and a toolchain containing Cargo, rustc and rustdoc in the same bin directory. Repository operations also need `/usr/bin/timeout` and Git.

The sandbox runs offline with a private Cargo home. For a checkout with crates.io dependencies, run `cargo vendor --locked --versioned-dirs /absolute/path/to/vendor` in a trusted copy of the pinned revision. Set `SCARLETT_CARGO_VENDOR` in `native.env` to that directory outside the worktree and scratch directory. Keep the tree in sync with the lockfile. This setup covers registry crates. Git dependencies need separate handling.

The `run_cargo_check` and `run_cargo_test` approvals can specify a repository-relative `directory` containing both `Cargo.toml` and `Cargo.lock`. Omit it for a root workspace. For Scarlett, use `{"package":"scarlett-health-rs","directory":"rust/scarlett-health-rs"}`. The sandbox mounts the entire checkout read-only so sibling dependencies remain available. The directory and both files must be real paths inside the checkout. Run the dispatch lab with `SCARLETT_REPLAY_NESTED=yes` to check this workflow.

Set `SCARLETT_REPLAY_VENDOR=yes` on the dispatch lab to add a locked dependency and generate a disposable vendor tree offline. The host Cargo cache must contain `itoa 1.0.19`. Run this with `--publish` to exercise the locked test and documentation tests before approval.

In a native release configured with a GitHub access token, open the factory’s repository settings and choose **Load GitHub repositories**. This checks the configured account with GitHub. Choose **Connect installation**, select a repository with push access, then choose **Link repository**. The displayed link ID identifies the project repository. The per-user default and reviewer credentials in Connections are separate from the server’s configured account.

To use pinned repositories, point `SCARLETT_LOCAL_REPOSITORY_MAP` at an absolute path to an operator-managed JSON file outside both directories. Replace the placeholders below with the project UUID, the project's repository **link** UUID and a full commit hash.

```json
[{
  "org_id": "local",
  "factory_project_id": "<project-id>",
  "project_repository_id": "<link-id>",
  "mirror_path": "/srv/scarlett/mirrors/project.git",
  "revision": "<full-commit-hash>"
}]
```

Omit `project_repository_id` only for an unlinked project. Git defaults to `/usr/bin/git`, configurable via `SCARLETT_GIT`. Each mapped run fetches one pinned commit into a private temporary directory. Missing or ambiguous entries fail closed. Direct turns have no repository access when a map is configured. Without a map, unlinked trusted sessions can use the configured worktree.

### Approved remote publishing

For a remote repository replace `mirror_path` with `remote_url`. The operator controls the source, revision, credential name and optional new branch. Keep the JSON file outside the checkout and restrict writes to the operator.

```json
[{
  "org_id": "local",
  "factory_project_id": "<project-id>",
  "project_repository_id": "<link-id>",
  "remote_url": "https://github.com/example/project.git",
  "revision": "<full-commit-hash>",
  "token_env": "SCARLETT_GIT_PROJECT_TOKEN",
  "publish_branch": "scarlett/work-123"
}]
```

Use a canonical HTTPS URL with no credentials, query or fragment. The lab also accepts HTTP on an explicit 127.0.0.1 port. For private access, set the named `SCARLETT_GIT_*` variable in the service environment to a repository-scoped token. Git uses HTTP Basic with username `x-access-token` and follows no redirects. Omit `token_env` for anonymous fetch. The server requires `/usr/bin/timeout` and limits each Git operation to 120 seconds.

Omit `publish_branch` for read-only access. Local Work runs with a destination can request one unified patch to existing regular files. Approve each tool call separately. Review the full diff, run a locked Cargo check or test in the read-only checkout, then compare the tree hash from `factory_apply_patch` with the `factory_publish` request. Publication creates a new branch with the pinned parent. Existing and default branches are protected. Use a fresh branch name for each publication. This workflow does not open or merge a pull request.

Run `bash rust/parity/run-dispatch-turn.sh --publish` and `--deny-publish` with Git, socat and the same lab dependencies as the queued turn. Both use an authenticated disposable Git HTTP backend and a synthetic token. The positive case verifies the exact commit parent, tree, single push and persisted transcript after restart. The denial case requires zero receive-pack requests. Use the loopback provider variables above to exercise a live model.

For a private certificate authority, set `SCARLETT_GIT_CA_FILE` to the absolute path of a readable PEM trust bundle. Git uses this bundle for HTTPS connections and still checks the server certificate. The service rejects HTTP remotes when this setting is present. Run the publication lab with `SCARLETT_REPLAY_GIT_TLS=yes` and OpenSSL installed to test a temporary private CA. The lab checks that the certificate fails verification without the bundle.

To start the proposed run and make the tool decisions in Chromium, set `SCARLETT_BROWSER_PARITY` to the built browser-parity executable, `MASTRACODE_UI_DIST` to the release web directory and `SCARLETT_REPLAY_PG_PORT=54339` before the same command. Use only the disposable lab with that port free. The browser selects the work item in Rule decisions, waits for its workspace to appear without reloading, then opens the waiting session from the sidebar. It checks each tool's arguments and reloads before the publication decision. The lab checks the Git remote, session ownership, card link and persisted transcript after restart.

The scripted cases `--unverified-publish` and `--conflict-publish` deliberately approve a publication without a successful build or after another writer creates the branch. Both require a failed run, unchanged refs and zero push requests.

Run `bash rust/parity/run-dispatch-turn.sh --branch-race` to create a competing branch during the push advertisement, after the absence check. The empty-ref lease must preserve the competing commit and prevent the client from sending a receive-pack payload.

Run `bash rust/parity/run-dispatch-turn.sh --revoke-publish` to revoke the binding while the remote branch check is in flight. The run must end with a binding error and no push attempt. The worker checks the binding again before starting the push and while it runs. If interrupted during transfer, check the remote before retrying. The remote might already have created the branch.

Temporary checkouts are removed when the run releases its workspace. After a crash or forced shutdown, inspect the dedicated sandbox temporary directory for abandoned `scarlett-run-*` checkouts before reusing the host.

### Direct GitLab reads and registration

The repository settings page reuses the organization's direct installation only when its stored host matches the configured GitLab endpoint. A display name alone cannot establish that match. A missing or mismatched host prevents remote repository lookup through that connection. For a legacy installation with no host, register a project explicitly to record the host.

To exercise the native settings page, start a fresh disposable Factory with a synthetic GitLab token and point `GITLAB_BASE_URL` at the loopback `intake-read-provider-standin.sh gitlab` fixture. Create an empty project. Pipe its UUID as a JSON string to `browser-parity PORT --gitlab-repository-fixture`. The browser blocks discovery and registration in turn, retries both, switches projects and links `gitlab-local/zeta`. Check for one installation, one repository and one membership in PostgreSQL after reload. This scenario writes to the disposable database.

For a linked direct installation, the repository POST accepts a `repository` object with string fields `externalId` and `slug`. Both must match a project visible to the connected account. The lookup uses the same paginated membership list as intake. A missing or mismatched project returns 404. The stored repository retains the source metadata, including the raw default branch. Checkout defaults to `main` if the branch is missing or invalid.

Run `bash rust/parity/capture-web-intake-read.sh ORIGINAL_CHECKOUT RUST_BINARY` in a disposable copy to regenerate `web-intake-read-original.json` and compare responses, provider requests and database snapshots. The isolated lab uses PostgreSQL, Bubblewrap, OpenSSL, socat, curl and jq. Only the original Factory needs Node and npm. Each row in `web-intake-read-cases.tsv` specifies the fixture stage, case name, request path and optional origin, separated by tabs.

Set `GITLAB_ACCESS_TOKEN` in the local server environment to enable direct GitLab status, project discovery and registration, issue and merge-request detail, and merge-request subscriptions. For a group token set `GITLAB_ACCESS_TOKEN_TYPE=group`. The default is personal. The server uses `https://gitlab.com` unless you set `GITLAB_BASE_URL` to a trusted HTTPS instance or a loopback HTTP fixture. Omit credentials, query parameters and fragments from the URL. Restart after changing these settings. Hosted deployments with `MASTRA_DEPLOYMENT_ID` do not use this direct client.

The client does not follow redirects. Each successful response is limited to 8 MiB and error details to 64 KiB. This integration does not start polling or provide full webhook ingestion. The lab uses synthetic tokens and a loopback fixture. Pass the native Rust Anything executable as the recorder and put its directory first on PATH. Several replays also run the recorder with Node unavailable, so an npm launcher will fail.

The native server matched 20 recorded HTTP responses: five each for issues, merge requests, subscriptions, and registration. The read cases covered validation, tenant boundaries, missing upstream records, and subscription target precedence. Registration reused the recorded installation ID on repeat; a separate first-registration check generated a fresh UUID and verified the stored org, user, host, and connection type.

To record the issue and merge-request cases again, start the isolated original once to initialize the disposable database. Seed `project-storage-fixtures.sql` before recording the merge-request cases. Then run the original-only recorders:

```sh
bash rust/parity/record-gitlab-issue-read.sh "$lab" "$recorder"
bash rust/parity/record-gitlab-merge-request-read.sh "$lab" "$recorder" \
  rust/parity/gitlab-merge-request-read-fixture.rs
```

The printed recording directories are separate from the canonical HTTP tapes. Keep their synthetic database rows and fixture settings when replaying against the native server.

### Factory MCP discovery

With a nonblank `MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER` in the launch environment, Rust serves `GET` and `HEAD /.well-known/oauth-protected-resource/mcp`. The launch environment is the process environment plus `.env`, `.env.local`, and `.env.development` read once at startup, as the original's dev command does; the process environment wins. The resource URL uses `MASTRACODE_PUBLIC_URL`, defaulting to `http://localhost:4111`. `GET /web/config/features` reports the same MCP availability on loopback. A dotenv file created after startup is not read, matching the original. A missing or blank issuer leaves discovery disabled. The `/mcp` tool endpoint still delegates; discovery neither validates tokens nor contacts the authorization server. To compare against the isolated original with the candidate built using `RUST_ANYTHING_REPO="$lab"`, run `bash rust/parity/replay-mcp-metadata.sh "$lab" /path/to/native-rust-anything "$candidate"`.

### Disconnected local model catalog

On a fresh database in the same isolated lab, `bash rust/parity/record-model-catalog.sh "$lab" /path/to/native-rust-anything "$candidate"` records model and provider reads from the shipped server with empty and populated settings, then replays them using the native-only candidate. The populated database includes personal and organization custom models, projects with each model scope, and linked sessions with historical or ambiguous bindings.

`SCARLETT_PARITY_COLD_MODEL_CATALOG=yes` is for this disconnected profile with an empty `HOME`, no gateway key, no v2 gateway, and no deployment-provided models. Session billing policy and model packs are available with `SCARLETT_PARITY_NATIVE_ONLY=yes`, when no live controller can override model selection. Visible stored built-in credentials and live sessions still require the original. The comparison does not exercise model calls or credentialed gateway discovery.

The local settings catalog (`GET /web/config/models` without a session address) can also use Rust without that switch. The front door reads gateway and deployment settings from the launch environment, including startup dotenv files, and checks the app data directory's `auth.json`. A missing or empty auth file and files containing only valid stored API-key records have native handling. Unsupported launch and auth combinations, including launch arguments, can leave the catalog unavailable in native-only mode. For the unscoped offline catalog, the original comparison found that stored API keys did not add built-in models. The `authstored` and `authmastra` profiles passed that historical comparison, along with empty and whitespace-key profiles; this does not establish live provider discovery or session-scoped parity. The recorded run is `/home/lewis/.cache/tmp/replay-logs/sr.39x2oH/replay-default-model-catalog.run.log`. The existing `replay-default-model-catalog.sh` still requires an original-service lab, so it is not a Node-free cutover check.

The replay also checks that unreadable custom provider credentials hide models from the affected catalog without hiding models from a separate, healthy scope.

The same replay exercises native personal defaults and model-pack saves, including replacing the default pack's first model, clearing preferences, and leaving other users' defaults untouched. It also removes providers from the selected scope and checks that the matching settings and model catalog update immediately without deleting another owner's entry. Writes are enabled only in native-only mode. These routes do not change the model of a running session.

In the disconnected native profile, saving or editing a custom provider updates only the selected owner's list. Moving a provider to a different origin requires new secrets. The save replay checks both scopes, duplicate names, redaction, and whether saved connection results are retained. To run only the unchecked save cases with an already migrated disposable database, set `SCARLETT_PARITY_PROVIDER_SAVE_ONLY=yes` when invoking the catalog recorder.

In the native-only profile, you can test a draft or saved connection, or require a successful test before saving. A test of a saved connection won't overwrite settings edited while the test was running. To compare with the shipped server, build the fixture with `rustc --edition 2024 rust/parity/provider-check-fixture.rs -o "$fixture"` and run `bash rust/parity/replay-factory-provider-checks.sh "$lab" "$output" "$recorder" "$fixture" "$candidate"` against the disposable database in the same isolated lab. It uses synthetic credentials and a loopback provider, checks the outbound calls and PostgreSQL results, and exercises concurrent edits. It does not verify live providers or hosted deployments.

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

All 18 cases matched without fallback or changes to stored build metadata. Scarlett's local sandbox cannot build templates: a project in the current organization returns `404 no_builds`, regardless of its stored build metadata or the POST body. Malformed, missing, and other-organization project IDs return `404 Project not found` first.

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

With the disposable database running, `bash rust/parity/replay-board-paths.sh "$lab" /path/to/native-rust-anything "$candidate"` checks that empty path segments return the unmatched response before any board read or write. API misses run with no Node on `PATH`; comparison mode also checks the original development HTML fallback.

For a catalog-only replay with cold and warm board registries, run:

```bash
bash rust/parity/replay-factory-intake-order.sh "$lab" /path/to/native-rust-anything "$candidate" --catalog
```

Eight cold and eight warm cases matched without fallback. The cold replay also verified persisted boards, phases, and migration markers. Cases cover sidebar ordering, an empty project that seeds Work, a project with only a custom board, Review with active or only terminal cards, legacy automation switches, and custom phase flow and diagnostics. The native Chromium Routing checks exercised the catalog, intake order, and route list against the real PostgreSQL lab, without intercepting those requests. Some diagnostics for invalid stored definitions still require the original.

`replay-board-create.sh` compares ordinary custom board creation on the original and Rust-only
servers. It checks the POST, immediate GET and catalog, project-scoped runner skills, durable phase
order and audit events, concurrent attempts at the same key, and rollback on an insert failure.
Review takeover is native. Unsupported inputs and complex validation errors still require the original. Proxy comparison mode
continues to send all board writes to the original rather than sharing a native writer with Node.

`replay-board-delete.sh` checks delete refusals and compares successful ordinary custom board
removal against the original. It verifies phases and target routes are removed, explicit intake
order is pruned and derived order invalidated, a stale deletion still seeds missing defaults,
and the board and route audits identify what was removed. It also checks simultaneous deletes and
rollback on a late version write. Rust-only mode owns supported deletions, including orphan-item refusals and the pending split for unseeded defaults. Comparison mode answers refusals natively but sends a successful delete to the original when the stored revision matches (`factory-board-delete.rs`, `Preflight::Delegate`). Review deletes have no Review-specific delegate. Requests that are not local mutations go to the original (`factory-board-routes.rs`). With `MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER` set, the shipped Factory adds its MCP routes and the `mcp` feature flag but leaves board-delete auth unchanged; the Rust server turns off `native_features` (`factory-units.rs`, `factory-board-routes.rs:158`), so every board delete proxies to the original.

`replay-board-replace.sh` compares local custom board edits with the original. It checks
revision validation, unchanged definitions with equivalent defaults, occupied phases,
the updated board and catalog, concurrency, audits, and rollback. Work edits and Review-key POSTs always go to the original (`factory-board-replace.rs`, the proxy branch near its top). Work reset delegates while the registry is unprepared or retired Review cards are in use. A Review replace delegates unless Review is an untouched seed. Stored definitions that fail to parse or compile still go to the original.

`replay-board-reset.sh` compares Work's reset on the original and Rust-only servers. It
checks first-use seeding with Triage, the current Work default without Triage for new
projects, and revision and audit changes even when the definition is identical. It
also checks occupied phases, including cards implicitly on Work, and verifies that a
late storage failure preserves the board, phases, version, and audit history.

`replay-board-phases.sh` compares native responses with the original for all four sort
orders, per-phase limits and windows, anchored positions, and related cards across boards.
It also covers text search, labels, source and Linear project picks, pull-request presence,
author trust, and person filters for involvement, authors, assignees, reviewers, and people
who worked on a card. Conditional requests cover the default view, `cards=true`, and search.
Legacy placements and nonlocal authorization still use the original.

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
bash rust/parity/replay-factory-work-item-patch.sh "$lab" /path/to/native-rust-anything "$candidate" \
  rust/parity-harness-rs/target/debug/factory-feed-checks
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

The installed Factory and Rust matched all nine cases without normalization. The candidate ran with no Node process or Node on `PATH` and handled all nine without fallback. The populated cases compare active and expired leases, not-yet-available work, tenant and card scoping, interactive-before-automated order, and the 50-row limit with uncapped totals; the extra case preserves the original 500 response for a corrupt board-to-work-item link. The runner blocks the original dispatcher from claiming only the synthetic rows, removes its fixtures, and clears the test-only cold-queue override to exercise native-only dispatch.

Native-only mode serves the PostgreSQL queue projection without the cold-queue override. It reports no active local slots (capacity 8 automated, 2 interactive); this is not live dispatcher slot accounting. Requests requiring unsupported legacy migration still delegate and return `501` when the original is disabled.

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
bash rust/parity/replay-factory-stored-board-decisions.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The native-only replay compares 11 refusals, including attempts to retry stale or missing cards. Live requests compare linked and unlinked approvals, card arming, valid retries, a same-evaluation transition that keeps a retry eligible, and rollback if a receipt or card write fails. The fixture blocks background leases and consent proposals on its own retry rows so each snapshot measures only the HTTP action. Execution of an approved run remains outside this replay.

The stored-board script resets a QA project before each server starts. It runs both list queries before issuing three retries in order. It checks the successful retry's timestamp against PostgreSQL before comparing response bodies.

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

The native loopback route rejects a missing or already-filed decision and reports the boards checked when no current rule takes the arrival, even with route-list forced.

To replay accepted requests, run each command against a separate fresh disposable database:

```bash
bash rust/parity/record-factory-intake-route-again-live-rules.sh "$lab"
bash rust/parity/record-factory-intake-route-again-live-rules.sh "$lab" "$candidate"
```

The second command uses the original to initialize the schema, then runs the Rust candidate without Node on its `PATH`. Both replays verify that a receipt survives restart and uses the current rule: disabling the rule leaves a fresh arrival unresolved, while two accepted requests for a new Jira arrival file one card through two resting phases, with one move audit and one transition history.

For an existing Jira origin whose stored key matches but whose integration id differs, both replays check three card locations: the proposed phase, another phase on that board, and another board. All three requests queue successfully without changing the card, provider facts, or unresolved arrivals.

To compare **Route Again** for a canonical Jira issue already in Work's initial resting phase, run against a fresh disposable database:

```bash
bash rust/parity/replay-factory-intake-route-again-canonical-jira.sh "$lab" "$candidate"
```

This replay drives the original and native HTTP routes, then checks that the first request fills missing Jira facts, invalidates the board read, and resolves the arrival without moving or rewriting the card. A repeat with no missing facts leaves the card and source unchanged. Working-phase filing, other existing-card reconciliation, and nonlocal authorization still require the original.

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

The runner compares six loopback GETs in native-only and comparison modes. When no Mastra Platform credentials are configured, the Rust service reports the missing Linear and Jira configuration and the unregistered channel accounts directly. The Jira Platform replay covers the configured service.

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

Warm a fresh disposable database as above, using only a synthetic `GITLAB_ACCESS_TOKEN`, loopback `GITLAB_BASE_URL`, and `SCARLETT_PARITY_SOURCE_CONTROL=gitlab`. Do not create or run live sessions. Stop the warm-up server after loading the project fixture. Load the following fixtures in order. Stored reads now use the configured source controls without a separate replay switch.

```bash
for fixture in transcript audit session-storage; do
  psql "$DATABASE_URL" -Xq -v ON_ERROR_STOP=1 -f "$lab/rust/parity/$fixture-fixtures.sql"
done
for group in audit-read session-reads session-delegation; do
  recording=$(mktemp -d "$lab/$group-replay.XXXXXX")
  rust-anything app record "$recording" --name "$group" --http --no-traps \
    --inputs "$lab/rust/parity/$group-inputs.jsonl" --ready 'GET /health' \
    --ready-timeout 30 -- npm --prefix "$lab" run dev
  rust-anything app replay "$recording"
  rust-anything app replay "$recording" --build "$candidate" --json
done
```

Both servers matched all 22 audit cases: 20 native, with two delegated for cursor encodings accepted only by the original. The cases traverse a page boundary between events with the same timestamp, combine action filters, resolve stored actor names, and exclude other organizations' events.

All 21 stored transcript cases matched without fallback. The cases distinguish database page membership from message display ordering, include messages on the wrong resource, and check private GitHub and other-organization GitLab sessions. The earlier delegation replay covered unsupported queries with Node. The live controller transcript oracle now compares 31 requests before seeding and 31 after seeding, including the captured wire responses.

### Project session sidebar

With the original stopped, start the disposable PostgreSQL database already warmed by the original and populated by `project-storage-fixtures.sql`. Use the synthetic GitHub and GitLab configuration (`SCARLETT_PARITY_SOURCE_CONTROL=github,gitlab`) and the same isolated namespace:

```bash
bash rust/parity/replay-session-rows.sh "$lab" /path/to/native-rust-anything "$candidate"
```

The replay covers sort and grouping order, owner and source visibility, pins and deep-open windows, query limits, exact response bytes and cache validators, plus empty, seeded, unknown-project, and bad-query cases. Rust handles the quiescent PostgreSQL view of unattached sessions. Card attachments, follows and noncanonical project IDs can still return `501`. Active and parked controller sessions are not represented by this database snapshot.

For activity, run `replay-session-activity.sh` with the same arguments; the runner uses a GitHub-only profile with no provider credentials. The quiescent profile also counts visible card sessions awaiting a person after a proposal or failure. The replay checks the activity JSON and cache validator without Node fallback. Running and parked sessions still require the original controller.

### Session titles

With the original stopped and the disposable database warmed and loaded with `project-storage-fixtures.sql`, run inside the isolated namespace:

```bash
bash rust/parity/replay-session-title.sh "$lab" /path/to/native-rust-anything "$candidate"
FAKE_PROVIDER_SERVER="$(bash rust/parity/build-fake-provider.sh)" \
  bash rust/parity/replay-session-title.sh "$lab" /path/to/native-rust-anything "$candidate" --generated
```

The replay compares manual title responses and checks that the selected conversation keeps its metadata, is pinned against automatic renaming, and gets the same title as the session sidebar. Local manual renames use the same ownership and integration checks in production and replay. The generated replay runs five POSTs with and without personal credentials for each of OpenAI Responses and Anthropic Messages. It checks API key selection against synthetic credentials, the Anthropic version, user agents, request bodies and stored title changes. An environment key alone must leave both titles unchanged and make no model calls. Run manual and generated commands in separate fresh disposable databases. Hosted authorization, Codex OAuth and other observer providers remain outside this replay.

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

The replay compares the empty 204 response, subsequent reads and repeat deletes, and the final PostgreSQL rows for linked and unlinked projects. A late project-delete failure rolls back intake release but keeps the earlier repository-link cleanup, as in the original. Projects with source-control sessions retire each session natively (board references cleared, session rows removed) before the connection is removed, as in the original; the `with-sessions` scenarios cover this, including a late failure after it. Native deletion requires the quiescent, native-only lab with `SCARLETT_PARITY_COLD_PROJECT_DELETES=yes`.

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

## OpenAI agent requests with a stored sign-in

Run both modes in the isolated network lab. Each seeds a synthetic personal Codex credential, restarts the server and compares workflow-builder and code-agent requests with the original.

```sh
for mode in with-key no-key; do
  STORED_SIGN_IN="$mode" ORACLE_ARTIFACT_DIR="$LAB/$mode" \
    bash rust/parity/run-factory-mastra-api-agent-generate-http-oracle.sh "$APP" "$candidate" || exit 1
done
```

The local generic agent route uses the environment key for provider calls. With that key absent, it reports missing credentials and makes no provider calls. Code-agent memory records the personal credential label and owner. This check exercises the local API and the Rust loopback HTTPS provider. Live Codex subscription transport remains unverified.

## Chat provider agent text

Run the keyed Mistral comparison in the isolated loopback lab. The driver sets a synthetic key and routes both apps to the same local provider. It compares outbound requests, generation responses, SSE and record-separated streams. The ordinary generation suite keeps its missing-key cases.

```sh
MISTRAL_ORACLE=yes ORACLE_ARTIFACT_DIR="$LAB/mistral" \
  bash rust/parity/run-factory-mastra-api-agent-generate-http-oracle.sh "$APP" "$candidate"
```

Run the same 11 cases for each of DeepSeek, Groq, OpenRouter, Cerebras, Together AI and DeepInfra. The default script requires the synthetic bearer token on every request. The lab compares both HTTP results and provider requests, including paths, message bodies and user agents.

```sh
CHAT_ORACLE=yes ORACLE_ARTIFACT_DIR="$LAB/chat" \
  bash rust/parity/run-factory-mastra-api-agent-generate-http-oracle.sh "$APP" "$candidate"
```

Use `CHAT_ORACLE=edges` with a separate artifact directory to replay 60 captured unary responses. These cover missing or incomplete usage, content filtering, text arrays, resource exhaustion, omitted object types and roles, and provider-specific finish reasons. Each upstream HTTP response succeeds. Seven payloads cause the original agent to return an error. The driver checks the saved results and compares the full normalized original and native responses.

## Interrupted provider streams

Run these checks separately in the loopback-only lab with the shipped reference app and the Rust release binary. Use a fresh artifact directory for each run.

```sh
oracle=rust/parity/run-factory-mastra-api-agent-generate-http-oracle.sh
STREAM_CANCEL_ORACLE=yes ORACLE_ARTIFACT_DIR="$LAB/cancel" bash "$oracle" "$APP" "$candidate"
STREAM_MEMORY_ORACLE=yes ORACLE_ARTIFACT_DIR="$LAB/memory" bash "$oracle" "$APP" "$candidate"
```

The cancellation check holds back the terminal provider event and disconnects the client after a text delta. Compare the before, in-flight, disconnected and control counts in each `*.cancel.jsonl`. Rust must close the upstream connection, preserve the seed messages and token count through the disconnect, and save the next completed turn. The reference service can continue producing after a disconnect, so the check records that behavior separately. The memory check compares completed HTTP exchanges and provider requests.

## Observational memory above the blocking threshold

Run this separately in the same isolated lab. Supply `ORACLE_FASTEMBED_MODEL` as the absolute path to the cached `fast-bge-small-en-v1.5` directory. The reference indexes observations locally. Without a populated cache it attempts a network download. Build the current fake provider before entering the lab.

```bash
set -euo pipefail
probe=$(mktemp -d "$TMPDIR/observer.XXXXXX")
STREAM_OBSERVER_ORACLE=yes \
  ORACLE_FASTEMBED_MODEL="${ORACLE_FASTEMBED_MODEL:?}" ORACLE_ARTIFACT_DIR="$probe" \
  bash rust/parity/run-factory-mastra-api-agent-stream-memory-http-oracle.sh "$APP" "$candidate"
```

The replay submits 85,000 repetitions of a word to each provider, then restarts the app and PostgreSQL. It compares eight HTTP responses and six scripted provider calls across OpenAI and Anthropic. Each run must retain the source ID, cursor and timestamp, report the stored observation token count and reuse the saved OpenAI item on the follow-up. The replay compares generated group IDs against the database before normalizing them. It does not check vector search.

Repeat with `STREAM_OBSERVER_ORACLE=tools` to seed an earlier lookup. The observer must see its arguments and result. The next provider request and the UI stream must omit the observed tool exchange while the database retains both source IDs.

## Stateful Factory lifecycle

The stateful scenario is separate from the one-request-at-a-time HTTP recording. It follows the project's and card's server-assigned IDs and advances the revision rather than comparing generated UUIDs. On a fresh reset in the same isolated lab, start the selected server on a free local port:

```sh
sh -ec "$reset"
PORT=4127 npm run dev
```

Once `/health` answers, run the scenario from a second shell **in that same namespace**, with the same disposable database settings:

```sh
cargo run --locked --manifest-path rust/browser-parity/Cargo.toml -- 4127
```

To check the experimental front door, stop the original, reset again, and start `PORT=4127 rust/app/target/debug/dev` in its place. The scenario passed against both builds: it found the newly created project in the collection response and compared every field, read the seeded Work board, created an intake card, saw an initial SSE ping, canceled the card, and confirmed stale and illegal moves returned `409` and `422` without changing the saved stage or revision. This does not cover long-lived feed updates or make those routes native.

## Dioxus browser acceptance

Build the client and the Rust ChromeDriver runner outside the network-isolated namespace. The runner expects Chromium and ChromeDriver at `/usr/bin/chromium` and `/usr/bin/chromedriver`.

```sh
MASTRACODE_UI_DIST="$(build-web)"
export MASTRACODE_UI_DIST
cargo build --locked --manifest-path rust/browser-parity/Cargo.toml --bin browser-parity
```

With feed recovery enabled, Chromium first blocks the initial Work board requests. It restores access to the board definition and clicks **Retry board** while the work items request is still blocked. After **Retry board view** appears, Chromium restores access to the work items, clicks the button and checks that the intake column renders without a page reload.

To exercise feed recovery, run the following in the disposable, loopback-only lab after starting the test server on port 4127. Set `BROWSER` to the runner's absolute path. The namespace must allow `ss -K` and have no other service on that port. The command closes the established test connections while leaving the listener running. A separate HTTP client creates a card while the board shows **Connecting…**. After the board returns to **Live**, that card must appear without a reload or another write. The client then creates a second card to check that live updates continue.

```bash
set -euo pipefail
[[ $(awk -F: 'NR > 2 {gsub(/ /, "", $1); print $1}' /proc/net/dev) == lo ]]
[[ ${SCARLETT_PARITY_DISPOSABLE_DB:-} == yes ]]
SCARLETT_PARITY_FEED_RECOVERY=yes "$BROWSER" 4127 card-editor.png |
  while IFS= read -r line; do
    printf '%s\n' "$line"
    if [[ $line == 'READY: interrupt the board feed' ]]; then
      ss -Knt state established src 127.0.0.1 sport = :4127 dst 127.0.0.1
    fi
  done
```

Keep build output outside the original source copy. Pass the absolute path returned by `build-web` into the isolated namespace. The script reads the current Dioxus manifest and checks that the HTML, loader and Wasm belong together. Older output directories can still contain a stale bundle. Reset the disposable database and start the native service with `PORT=4127` and `MASTRACODE_UI_DIST` set. Run `browser-parity 4127 card-editor.png` in the same namespace using the Rust binary built above. The native executable disables delegation. A 501 response signals an unported request path.

For the native-only settings scenario, use the database after the [disconnected local model catalog replay](#disconnected-local-model-catalog) has finished the personal preference cases. The scenario needs the Oracle endpoints and project fixtures with no personal model packs. Stopping just after seeding the catalog leaves a Personal pack that prevents the empty-state check. Start the Rust front door with `SCARLETT_PARITY_NATIVE_ONLY=yes`, `SCARLETT_PARITY_COLD_MODEL_CATALOG=yes`, the same fixture encryption key, and the release UI distribution. Run `browser-parity 4127 --native-settings-fixture` in the lab. Chromium opens the deep link, checks the Wasm resource, and reloads after setting a theme. Under **Models**, it switches between **Factory defaults** and **Personal defaults**, verifies that model pack edits persist independently, and checks that clearing personal defaults leaves the Factory unchanged. It also verifies that Factory details edits persist and saves `native-settings.png` in the working directory.
For the failed new-session start recovery, use the same disposable loopback-only lab and a fresh local Factory with an empty Work session list. Start the native Rust front door with its release Dioxus assets, set `BROWSER` to the runner's absolute path, then run `printf '"%s"\n' "$PROJECT_UUID" | "$BROWSER" 4127 --session-start-fixture`. Chromium opens `/factories/{project}/new`, redirects to `/factories/{project}/user/new/{draft}`, blocks `POST /api/agent-controller/code/sessions`, and checks that the start error offers **Retry starting session** while the draft ID stays in the route. It also checks that `GET /api/agent-controller/code/sessions/{draft}/threads/{draft}/messages` is still 404 before retry. After the blocked request is cleared, the browser clicks Retry, verifies redirect to the same draft thread, reads its empty transcript through that endpoint, reloads the thread page, and verifies the persisted empty transcript again. The fixture performs no provider call or model change.

To test custom endpoints, start the loopback fixture with `"$fixture" provider-requests.jsonl` in the same lab. Run `browser-parity 4127 --native-provider-settings-fixture`. The scenario checks draft model discovery and replies, checked saves, saved secret preservation, failure diagnostics, successful retry after changing a broken URL, persistence of the recovered model after reload, and removal of same-named endpoints from separate scopes. It also checks that endpoint changes refresh the personal model picker without a page reload.

The disconnected browser run also checks that neither built-in provider list shows the unconnected gateway or custom endpoints. If the server supplies built-in credentials, the list displays the Factory and Personal credentials separately. Managing built-in keys and OAuth connections is not covered by this scenario.

The browser scenario exercises the real Wasm asset, onboarding, live board updates over SSE, card filtering and editing, stage history after a move and reload, board creation and settings, intake rule editing and rule/board order persistence, overview range filtering, session filtering and transcript pagination. The transcript fixture supplies 102 timestamped messages and a separate empty thread. For linked repository inventory and switching between existing factories, run `browser-parity 4128 --repositories-fixture` on the populated database after the [Factory read comparison](#populated-factory-read-comparison), with synthetic GitHub and GitLab tokens, a loopback GitLab base URL and `MASTRACODE_UI_DIST`. This scenario temporarily replaces one fixture link to check stale membership errors and retry. It excludes and re-includes that repository, verifies both states after reload and checks the narrow layout in Chromium. Neither scenario exercises live provider calls or agent runs.

Chromium also verified revision-checked board deletion, duplicate pack and model validation, model reorder and thinking levels, pack rename and default persistence, removal of the current default, and model-scope changes. Model settings writes use native project settings; board deletion still uses the original backend.

## Work-item create OutsideContract fallbacks

Status of the native filing fallbacks (`factory-work-item-create-source.rs`, `factory-work-item-create-route.rs`, `factory-work-item-transition.rs`, `factory-work-item-working-pr.rs`). Each `OutsideContract` return proxies to the shipped JavaScript, so none is a native port yet.

- Route filing, `create-route.rs` (second move, L137): the shipped second move is a `system` actor `factory-intake-route` with `routeFiling: true`, and does not queue a stage message. The blocker is that the Work board's only resting phase is `intake`, so every non-initial route target is a working phase (`planning` or `execute`). Those start a run (`phaseRunDecision` → `invokeSkill`), and native `transition.rs` returns 503 for working targets. `commit()` cannot express a run start, so this needs a run-start port before L137 can be ported.
- Upsert reuse plan, `create-source.rs` (`plan_reuse` returns `None`): unreachable. `factory_work_item_sources.integration_id`, `source_type`, and `external_id` are `NOT NULL`.
- Upsert reuse mismatches, `create-source.rs` (integration, type, workspace, external-id mismatch): reachable by seeding a source row whose `source_key` matches but whose columns disagree. The table has no `CHECK` constraints. Porting them requires recording the shipped `reuseMode: "non-stage"` behaviour (`node_modules/@mastra/factory/dist/storage/domains/work-items/base.js`, `#upsert`) first.
- Transition, `factory-work-item-transition.rs` (`OutsideContract`): snapshot missing, `from` not resting, locked board mismatch, card missing, stale revision. Not yet recorded.
- Working PR, `factory-work-item-working-pr.rs` (retired Review cards, `present_as_work` and `review_placements_kept`, ported in 07aaf87): `replay-working-pull-request.sh` compares original and native responses and PostgreSQL effects for a kept open Review card and a Done card that presents as Work, with no fallback. It passes at 33291b0.

The disposable replay `replay-factory-work-item-create.sh` passes in about two minutes through `run-all-replays.sh` at this commit.
