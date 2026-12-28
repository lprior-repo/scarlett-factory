# Scarlett — self-hosted software factory

Scarlett turns work items into plans, tested changes and code reviews. The Rust server (`dev`) runs on loopback with PostgreSQL and a Dioxus web interface. **Evaluate it on a dedicated host and a disposable database.** A working board does not mean a model, verifier or remote repository is connected.

## What Scarlett can do

| Task | What to expect |
| --- | --- |
| Organize work | Create cards, edit boards and order intake rules. The [Work board](crates/scarlett-runtime/src/boards/work_seed.rs) includes Intake, Triage, Planning, Building and Review. Its working phases start manually by default, and submitted plans need approval. |
| Connect repositories | Link GitHub or GitLab repositories. With intake configured, Scarlett can poll [open GitHub issues](crates/scarlett-server/src/api/factory-github-backlog.rs) and GitLab merge requests. |
| Review changes | Track new MR commits on the same card and record a verdict for the reviewed commit. [Posting comments](#gitlab-review-setup) is a separate opt-in. |
| Run coding tasks | Choose a direct model or the [embedded Auto router](#model-routing). For a mapped Rust repository, agents can propose a patch, run sandboxed Cargo tests and request publication of the tested tree. Publishing a branch is not the same as merging it. |
| Operate a fleet | Inspect queue capacity, blocked work, verification and usage in **Operations**. Pause intake, reconcile charges and inspect held turns with `dev fleet-control`. The [daily report](crates/scarlett-runtime/src/daily.rs) summarizes flow, failures, published cards and recorded costs. |

## What to update next

1. **Finish GitLab setup in the UI and test it on a hosted project.** Give operators a way to enable intake, confirm the destination project and see whether comment posting is disabled, pending or complete. The [two-push fixture](crates/scarlett-server/src/api/factory-gitlab-backlog-tests.rs) supplies the verdict itself. Repeat it with a real reviewer: one MR, one card and one comment updated to the second commit.
2. **Bring the embedded router in line with Billion Token Router.** Scarlett builds [its own router](crates/scarlett-router/). Its [local model](crates/ai-deals-core/src/domain.rs) is still Qwen4. Separate the GPU model from the scoring baseline and test Muse Glimmer routing. Verify secret redaction for requests, streamed replies, errors and logs before relying on it for sensitive work.
3. **Qualify a release from a clean checkout.** Run `bash scripts/release-gate.sh` for the workspace, WebAssembly, database and browser checks. Then [exercise local publication](#check-local-coding-end-to-end) and retain the report for that revision. Test rejection of invalid receipts separately. Neither a health check nor the archived v4 results establishes release readiness.

See [installation](#opt-in-native-service-candidate) and [repository configuration](docs/repository-checkouts.md) before enabling dispatch. The [route audit](docs/gaps/web-route-native-gaps.md) and [UI smoke results](docs/gaps/ui-native-only-gaps.md) describe earlier revisions, not current coverage.

The application shares a root Cargo.lock. `scarlett-core` owns deterministic
decisions, `scarlett-runtime` runs adapters and workers, `scarlett-server`
serves HTTP, and `scarlett-web` builds the Dioxus interface. Run
`cargo run --locked -p scarlett-server --example architecture` at the root
to check the package boundaries and count physical Rust lines. Append
`-- /path/to/baseline` for a before/after comparison. Application counts
exclude dedicated tests, examples and proofs but include inline tests.

## Check local coding end to end

On a clean evaluation checkout, run `bash scripts/second-host-acceptance.sh publish`
as a non-root user with a local model serving `http://127.0.0.1:11001/v1/models`.
The [script](scripts/second-host-acceptance.sh) builds the server and verifier tools,
uses disposable PostgreSQL and a loopback Git remote, and writes evidence under
`verification/second-host/`. It checks that the parent fails, the published
change passes, replay succeeds and a conflicting publication is refused.
It runs only the `publish` case. The [acceptance example](crates/scarlett-server/examples/acceptance.rs)
also defines separate rejection cases. This check does not contact a hosted Git forge.

### Spending controls

For funded dispatch, set `SCARLETT_FUNDING_POLICY` to an absolute path. One
entry can fund a whole project, with `projectLimitMicrousd` as its spending cap.
`retryPolicy.reservationMicrousd` is the budget for each attempt, including the
first. Each call settles at the exact charge Surplus reports. When a reply
carries none, as after an interruption, Scarlett reads it from Surplus's request
records. A charge still unknown after ten minutes, or one that can never be
looked up, settles at the full reservation and is marked as an estimate. A
charge above the reservation settles at the reservation and is recorded as an
overrun. `pricing` applies only to providers that report no charge; without it,
their calls settle at the full reservation. Check the [funding policy fields](crates/scarlett-runtime/src/funding_policy.rs)
before dispatch. Use `dev fleet-control funding-unsettled` to inspect unsettled calls
and overruns, and `dev fleet-control funding-settle --help` for manual settlement.

## Scarlett Factory v4 specification

The normalized [Scarlett Factory specification](verification/scarlett-v4/ScarlettFactory.md) contains the endpoint contract, requirements, implementation status, and verification artifacts. The source bundle is available locally at `~/Downloads/12-19-Scarlett-v4-cleaned.zip`; do not copy it into this repository. Extract it outside the checkout only if you need an artifact not included with the normalized specification. Archived status and check results describe the `42db5275` baseline, not the current checkout. A passing contract model does not establish that the Rust implementation passes the same cases.

The agent-to-agent (A2A) API was removed on 2026-12-24. The v4 bundle still lists
its two operations (`get_api_well_known_agentId_agent_card_json` and
`post_api_a2a_agentId`). The bundle is checksummed, so it is left as written.
Those two operations are superseded.

## Verified Factory reviews

The [Verified Factory v3 workspace](verification/verified-factory/README.md) includes
the lease engine, control plane, shell, conformance suite and review board.
To enable **Settings → Verification** in a local development checkout,
run these commands from the repository root before launching the server.
Set `DATABASE_URL` and a stable `FACTORY_CREDENTIAL_ENCRYPTION_KEY` as
described below. Use a dedicated evaluation database.

```sh
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
export SCARLETT_VERIFICATION_ROOT="$PWD/verification/verified-factory"
cargo build --locked --manifest-path "$SCARLETT_VERIFICATION_ROOT/Cargo.toml" -p factory-cli
export SCARLETT_VERIFICATION_CLI="$CARGO_TARGET_DIR/debug/factory-cli"
(cd crates/scarlett-web && dx build --platform web --release)
# Set SCARLETT_DIOXUS_UI_DIST to the absolute public directory printed by dx.
PORT=4112 cargo run --locked -p scarlett-server --bin dev
```

Open `http://127.0.0.1:4112/dioxus/`. The local API exposes
`GET /web/verification` and `POST /web/verification/review`. The POST
runs only the deterministic review board on the configured workspace.
A completed review returns HTTP 200, including a rejection. Read
`certificate.approved` for the verdict. A busy board returns 409, missing
configuration returns 503, and a CLI failure returns 502. The latest
certificate is kept in memory until a new review or a server restart.
The native service installer does not package the review CLI. From a
persistent checkout, run the following as the service user to install it
and print the two settings for `~/.config/scarlett/native.env`.
Add or update those lines alongside the existing database settings.

```sh
cargo install --locked --path verification/verified-factory/crates/factory-cli --root "$HOME/.local"
printf 'SCARLETT_VERIFICATION_CLI=%s\n' "$HOME/.local/bin/factory-cli"
printf 'SCARLETT_VERIFICATION_ROOT=%s\n' "$PWD/verification/verified-factory"
```

Keep the checkout readable by that user. Restart the native server after
updating its environment and check that `GET /web/verification` returns
`"enabled": true`. Rebuild the CLI when updating Verified Factory.

Run the read-only status comparison and application checks separately.
The route census includes expected client errors and unavailable services.
A matching status alone does not verify a successful provider call.

```sh
cargo build --locked --manifest-path tools/native-smoke/Cargo.toml
smoke=tools/native-smoke/target/debug/native-smoke
"$smoke" check-native-reads
"$smoke" native-api
# On a disposable instance with verification enabled only
SCARLETT_DISPOSABLE_DB=1 "$smoke" native-api --review --mutate
# Requires Chromium and matching ChromeDriver
SCARLETT_DISPOSABLE_DB=1 SCARLETT_UI_BASE_URL=http://127.0.0.1:4112/dioxus "$smoke" verification-ui
```

## Local observability and provider registry

Use a dedicated, single-user database. Set these variables before starting
the native server to enable both integrations.

```sh
export SCARLETT_LOCAL_OBSERVABILITY=1
export SCARLETT_PROVIDER_REGISTRY=/absolute/path/to/provider-registry.json
```

A completed verification review writes a workflow span, duration metric,
log entry and verdict score in one PostgreSQL transaction. The latest
certificate stays in memory. The telemetry omits source code, findings,
credentials and command output. The local API reads records where both
the user and organization IDs are either absent or `local`. This includes
unscoped spans already in the database.

The read API covers full and lightweight traces, branches, individual
spans, trajectories, metrics, logs, scores, feedback and discovery.
Use `GET /api/observability/capabilities` to check availability.
Advanced queries, aggregates, delta polling and external signal ingestion
are unsupported by this local adapter.

The repository ships no registry file. Write one at an absolute path, and
include only public metadata and response data. Without a registry, provider
lists are empty. The server reads the file when a provider list is requested.
The file supports read-only processor and tool provider lookups. It cannot
authenticate to or execute a provider.

Run the following checks on a disposable instance. The seeded check uses
Docker and psql with the `scarlett-factory-pg` container, `factory` user
and `factory` database by default. Override them using
`SCARLETT_PG_CONTAINER`, `SCARLETT_PG_USER` and `SCARLETT_PG_DATABASE`.
For a local disposable PostgreSQL server instead of Docker, set
`SCARLETT_PG_TEST_SOCKET_DIR` to its absolute Unix socket directory and
`SCARLETT_PG_DATABASE` to the app's disposable database name.
The review check requires the CLI setup above and retains its telemetry.

```sh
"$smoke" check-native-reads --local-integrations
SCARLETT_DISPOSABLE_DB=1 "$smoke" observability
SCARLETT_DISPOSABLE_DB=1 "$smoke" review-telemetry
# On a test server launched with SCARLETT_PROVIDER_REGISTRY pointing
# to a registry file you wrote
"$smoke" provider-registry
```

## Services and logs

Local session sandboxes default to `~/.scarlettcode/web/sandboxes`. Set `SCARLETTCODE_LOCAL_SANDBOX_ROOT` to change that root. Pinned repository runs use separate temporary checkouts.

The Rust server listens on `127.0.0.1:4112` and reads `~/.config/scarlett/native.env`. `scripts/install-service.sh` installs the server, Dioxus UI and both service units. It leaves service state unchanged. Use a private database copy during evaluation. Keep the original encryption key when restoring existing credentials.

[Repository configuration and approval tests](docs/repository-checkouts.md) cover pinned checkouts, private HTTPS certificate authorities, and new-branch publication. Git transport uses the token named in the repository mapping. The GitHub personal tokens on the Connections page are separate integration credentials.

Check the service after installation with the following commands.

```bash
systemctl --user status scarlett-native
journalctl --user -u scarlett-native -f
curl --fail http://127.0.0.1:4112/ready
```

### Operator commands

The server binary also carries the operator commands. An installed release names it `~/.local/lib/scarlett-native/current/scarlett-native`.

| Command | Purpose |
| --- | --- |
| `dev` | Run the server |
| `dev verify` | Check an approved patch in a sandbox and issue a signed receipt. The [verifier service](deploy/systemd/scarlett-native-verifier.service) runs `dev verify serve`. This is separate from the Settings review board. |
| `dev fleet-control` | Pause, resume, inspect or reconcile fleet intake, settle provider calls, release held turns |

## Configuration

Use the [normalized Scarlett Factory specification](verification/scarlett-v4/ScarlettFactory.md) for interface contracts and configuration details. The source bundle is available locally at `~/Downloads/12-19-Scarlett-v4-cleaned.zip`; do not copy it into this repository. Extract it outside the checkout only if you need an artifact not included with the normalized specification.

## What it uses

The native service uses the Rust crates under `crates/`:

| Service     | Provider                                   | Configured by                       |
| ----------- | ------------------------------------------ | ----------------------------------- |
| Storage     | PostgreSQL with pgvector                   | `DATABASE_URL`                      |
| Auth        | Native routes remain incomplete | —                    |
| Source code | GitHub access token or GitHub App, and/or GitLab access token | `GITHUB_ACCESS_TOKEN` (or `gh` login), `GITHUB_APP_*`, `GITLAB_*` |
| Sandboxes   | Local — agent commands run on this machine | —                                   |
| Secrets     | AES encryption of stored credentials       | `FACTORY_CREDENTIAL_ENCRYPTION_KEY` |

> [!WARNING]
> Use a dedicated machine. Local sessions run as the service user. Offline Cargo checks in a restricted sandbox do not isolate the entire service. Do not expose the loopback server through a tunnel or reverse proxy.

## Native service entrypoints

The native candidate is installed and managed through `scripts/install-service.sh` and the user unit in `deploy/systemd/`. It requires `DATABASE_URL` and `FACTORY_CREDENTIAL_ENCRYPTION_KEY`; configure these in `~/.config/scarlett/native.env`. The server binds to loopback on port 4112. Unported routes may return `501 native_route_unavailable`.

## Try the board without a provider

Open **Work → New work item**, enter a title and choose **Create work item**. Reload and reopen the card to check persistence. Use **Routing** to inspect intake rules and history. This checks the board without spending money on model calls.

## GitLab review setup

1. Set `GITLAB_ACCESS_TOKEN` in the private service environment. For a group token set `GITLAB_ACCESS_TOKEN_TYPE=group`. For self-managed GitLab set `GITLAB_BASE_URL`. Restart the service and check **Settings → Connections**.
2. In repository settings, choose **Load GitLab projects**, select the project and **Register GitLab project** if needed. Connect the installation, select the repository and choose **Link repository**. Keep the link ID for the repository map.
3. **Linking does not subscribe the project.** The Routing page edits rules, not source subscriptions. Inspect `GET /web/intake/config` and `GET /web/intake/bindings` on the local server before changing either. Use the encoded source `id` from `GET /web/gitlab/projects`, not the repository link ID.
4. Use the [local intake API](crates/scarlett-server/src/api/factory-intake-mutation-route.rs) to enable `gitlab` with `PUT /web/intake/config`, preserving existing `sourceIds` when adding the source. Bind it with `PUT /web/intake/bindings` using `integrationId` (`gitlab`), `sourceId` and `factoryProjectId`. **Rebinding moves the source away from its previous project.** Read both settings back. The [poller](crates/scarlett-server/src/api/factory-gitlab-backlog.rs) checks open MRs in batches on a 30-second timer. A full sweep can take multiple ticks.
5. To allow review notes on GitLab, grant comment access and set `SCARLETT_REVIEW_COMMENTS` in the service environment, then restart. The [allowlist](crates/scarlett-server/src/api/factory-review-comments.rs) uses comma-separated entries such as `gitlab:gitlab.com/12345,github:example/repo`. Use the numeric GitLab project ID, not the Scarlett link ID. Leave it unset to keep verdicts on the board.

A review comment reports a verdict for a specific commit. It does not approve or merge the MR in GitLab.

## Opt-in native service candidate

The native Rust server still has unported Factory routes. Its startup checks and migrates the database schema. For evaluation, use a separate disposable copy of Factory data. Keep the live Factory database on the existing service until the remaining cutover checks pass.

Create a separate evaluation database and protect its environment file. Preserve any existing configuration when repeating setup.

The native unit sets `SCARLETT_SKIP_DOTENV=true`. It reads `~/.config/scarlett/native.env` and skips the checkout’s dotenv files. Transfer only the settings you need. Keep the environment file private.

| Integration | Settings |
| --- | --- |
| GitHub | `GITHUB_ACCESS_TOKEN` or the GitHub App settings `GITHUB_APP_ID`, `GITHUB_APP_PRIVATE_KEY`, `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET`, `GITHUB_APP_SLUG` and `GITHUB_APP_WEBHOOK_SECRET` |
| GitLab | `GITLAB_ACCESS_TOKEN`, `GITLAB_ACCESS_TOKEN_TYPE`, `GITLAB_BASE_URL`, `GITLAB_WEBHOOK_SECRET` |
| MCP | `SCARLETT_FACTORY_MCP_AUTHORIZATION_SERVER` |

```bash
mkdir -p ~/.config/scarlett
cp --no-clobber deploy/native.env.example ~/.config/scarlett/native.env
chmod 600 ~/.config/scarlett/native.env
```

Point `DATABASE_URL` at the evaluation database. For a copy that includes encrypted credentials, set `FACTORY_CREDENTIAL_ENCRYPTION_KEY` to the key that encrypted those records. For a fresh database, generate a key with `openssl rand -base64 32`. Keep the key stable across restarts and back it up securely. See [working phases and repository checkouts](docs/repository-checkouts.md) for optional provider, sandbox and Git settings.

Install the Rust `wasm32-unknown-unknown` target, Dioxus CLI 0.7.12, `jq` and `curl`. Run `bash scripts/release-gate.sh tools` to check the [release prerequisites](scripts/require-tool.sh). Keep port 4112 reserved for the service. The unit reports started once `/ready` answers. The installer builds the locked server and Dioxus UI under `~/.local/lib/scarlett-native`, then switches the `current` link. It preserves previous releases and leaves service state unchanged.

```bash
scripts/install-service.sh
systemctl --user daemon-reload
```

To build a release before configuring the service, run `scripts/install-service.sh --stage`. This prints the release path and leaves the active release and units alone. After preparing `native.env`, pass the printed path to `scripts/install-service.sh --activate /absolute/path/to/release.XXXXXXXX` and run `systemctl --user daemon-reload`. Activation updates the unit links and switches `current` without starting or restarting processes.

Enable it only for the isolated evaluation database. Check the model catalog separately because it can fail even when readiness succeeds.

```bash
systemctl --user enable --now scarlett-native.service
curl --fail http://127.0.0.1:4112/health
curl --fail http://127.0.0.1:4112/ready
curl --fail --silent --show-error http://127.0.0.1:4112/web/config/models | jq -e '.models | type == "array"'
```

Stop and disable the candidate with `systemctl --user disable --now scarlett-native.service`. These commands leave any existing `scarlett.service` unchanged.

### Reverting a native evaluation release

Before upgrading, run `scripts/backup-native.sh --env-file "$HOME/.config/scarlett/native.env" "$HOME/scarlett-backups"`. Activation checks for a backup newer than the installed release. To revert, stop the service and switch back to the last active release. If the schema changed, use [restore-native.sh](scripts/restore-native.sh) with a separate empty database and the matching backup.

```bash
scripts/install-service.sh --rollback
systemctl --user daemon-reload
```

Rollback swaps `current` and `previous`. It requires two installed releases and an existing `native.env`. Releases from before the pause files ignore them, so a paused system starts working again. Keep the services stopped instead.

Switching files leaves the database and environment unchanged. Confirm schema compatibility or restore the matching backup into a separate evaluation database before starting the server. Repeat the health, readiness and catalog checks afterwards.

## Model routing

Choose one mode in `~/.config/scarlett/native.env` and restart the service. Without either mode, agent turns stay off. `/ready` does not test inference.

- **Direct provider:** Set `SCARLETT_TURN_PROVIDER_URL` and `SCARLETT_TURN_MODEL`. Include `SCARLETT_TURN_PROVIDER_KEY` only if required.
- **Embedded Auto:** Set `SCARLETT_ROUTER_LISTEN=127.0.0.1:11410` and omit the direct URL. The [server](crates/scarlett-server/src/model_router.rs) uses `http://127.0.0.1:11410/v1` and defaults to model `auto` when `SCARLETT_TURN_MODEL` is unset. Use that endpoint in any funding policy. Supply a Surplus key in `SCARLETT_TURN_PROVIDER_KEY` for marketplace access. `SCARLETT_ROUTER_LOCAL=true` enables local GPU routes and permits startup without a Surplus key.

Marketplace requests send prompts and code to third-party sellers. Enabling local routes does not enforce local-only routing. For a local-only evaluation, use a direct local provider without marketplace forwarding.

### Optional local dispatch and repository profile

For repository work, create a dedicated worktree and use the absolute paths returned by `rustup which cargo` and `rustup which rustc`. Keep `rustdoc` beside those executables. For crates.io dependencies, configure [offline dependency staging](docs/repository-checkouts.md) with `SCARLETT_CARGO_VENDOR`. Omit the provider key if the local provider accepts anonymous requests.

```ini
SCARLETT_TURN_PROVIDER_URL=http://127.0.0.1:11001/v1
SCARLETT_TURN_PROVIDER_KEY=synthetic-local-only
SCARLETT_TURN_MODEL=qwen4-35b-a3b
SCARLETT_SANDBOX_WORKTREE=/tmp/scarlett-native-evaluation/worktree
SCARLETT_CARGO=/absolute/workstation/path/to/cargo
SCARLETT_RUSTC=/absolute/workstation/path/to/rustc
SCARLETT_LOCAL_REPOSITORY_MAP=/tmp/scarlett-native-evaluation/repositories.json
SCARLETT_GIT_CA_FILE=/tmp/scarlett-native-evaluation/ca.pem
SCARLETT_GIT_DISPOSABLE_TOKEN=synthetic-loopback-only
```

Use the [repository configuration guide](docs/repository-checkouts.md) to bind the project and repository link to a pinned revision. For [approved publishing](docs/repository-checkouts.md#approved-remote-publishing), set `token_env` to `SCARLETT_GIT_DISPOSABLE_TOKEN` in the map and choose a fresh branch for each run. The example assumes a disposable HTTPS Git server with a private CA. Omit the CA setting for a publicly trusted certificate. Restart the evaluation service after changing its environment.

Automated dispatch accepts optional JSON profiles in `SCARLETT_ROLE_PLANNER`, `SCARLETT_ROLE_CODER`, `SCARLETT_ROLE_REVIEWER` and `SCARLETT_ROLE_REPAIR`. For example, `{"model":"qwen4-35b-a3b","instructions":"Review the change and report findings.","allowed_tools":["factory_read_file"]}` restricts a reviewer to reading files. Profiles can only remove available tools. An explicit session model selection takes precedence over the profile's local model.

## Troubleshooting

- **Service:** Check `scarlett-native.service` status and logs, then query `/health` and `/ready` on port 4112.
- **Port changes:** The shipped native service binds to loopback port 4112.
- **Missing issues or merge requests:** Check repository access, intake configuration, project bindings and **Routing** history. For GitLab see [review setup](#gitlab-review-setup).
- **Start limit:** If systemd refuses a start with `start-limit-hit`, fix the cause, run `systemctl --user reset-failed <unit>`, then start the unit again.
- **Verifier:** The [verifier unit](deploy/systemd/scarlett-native-verifier.service) requires both `verifier.env` and `policy.json` under `~/.config/scarlett/verifier/`. Activation can generate a key pair; it does not supply those two files. Keep database and provider credentials out of the verifier environment.

See the [native service configuration](deploy/native.env.example) and [normalized specification](verification/scarlett-v4/ScarlettFactory.md) for additional details.

## License

Apache-2.0
