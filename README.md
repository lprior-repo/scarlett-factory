# Scarlett — native Rust Factory candidate

Scarlett is a self-hosted Rust software factory for velvet-ballistics beads. The native server and workers are installed from `install-native-user-service`. The implementation is incomplete; review the [web route gaps](verification/legacy-rust/parity/web-route-native-gaps.md) and [native UI gaps](verification/legacy-rust/parity/ui-native-only-gaps.md) before using it for a workload.

Before you install or run it, read the [operator guide](docs/operations.md). It covers requirements, the local release gate, verifier setup, spending limits, start and stop, logs, backups, upgrades, rollback, merge worker settings and the known limits. Several of those limits affect safety and money.

The application shares a root Cargo.lock. `scarlett-core` owns deterministic
decisions, `scarlett-runtime` runs adapters and workers, `scarlett-server`
serves HTTP, and `scarlett-web` builds the Dioxus interface. Run
`cargo run --locked -p scarlett-server --example architecture` at the root
to check the package boundaries and count physical Rust lines. Append
`-- /path/to/baseline` for a before/after comparison. Application counts
exclude dedicated tests, examples and proofs but include inline tests.
See [verified publication](docs/verified-one.md) for the isolated operator flow.

## Check local coding end to end

Use the [live acceptance check](docs/verified-one.md) to test the coding loop
with a local model, disposable PostgreSQL and a loopback Git remote. No
hosted GitHub or GitLab account, Node service or historical parity inventory
is required. The fixture starts with a failing test, checks each tool request,
and tests the published result from a fresh clone. `/ready` alone does not
exercise this path.

For funded dispatch, set `SCARLETT_FUNDING_POLICY` to an absolute path. In each
entry, `retryPolicy.reservationMicrousd` is the budget for each attempt,
including the first. Without `pricing`, each successful call keeps its full
reservation until an operator settles it. The [spending policy](docs/operations.md#5-spending-policy)
section gives the prices, the failure rules and the settlement commands.

## Scarlett Factory v4 specification

The normalized [Scarlett Factory specification](verification/scarlett-v4/ScarlettFactory.md) contains the endpoint contract, requirements, implementation status, and verification artifacts. The source bundle is available locally at `~/Downloads/12-19-Scarlett-v4-cleaned.zip`; do not copy it into this repository. Extract it outside the checkout only if you need an artifact not included with the normalized specification. Archived status and check results describe the `42db5275` baseline, not the current checkout. A passing contract model does not establish that the Rust implementation passes the same cases.

## Verified Factory reviews

The [Verified Factory v3 workspace](verification/legacy-rust/verified-factory/README.md) includes
the lease engine, control plane, shell, conformance suite and review board.
To enable **Settings → Verification** in a local development checkout,
run these commands from the repository root before launching the server.
Set `DATABASE_URL` and a stable `FACTORY_CREDENTIAL_ENCRYPTION_KEY` as
described below. Use a dedicated evaluation database.

```sh
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
export SCARLETT_VERIFICATION_ROOT="$PWD/verification/legacy-rust/verified-factory"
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
cargo install --locked --path verification/legacy-rust/verified-factory/crates/factory-cli --root "$HOME/.local"
printf 'SCARLETT_VERIFICATION_CLI=%s\n' "$HOME/.local/bin/factory-cli"
printf 'SCARLETT_VERIFICATION_ROOT=%s\n' "$PWD/verification/legacy-rust/verified-factory"
```

Keep the checkout readable by that user. Restart the native server after
updating its environment and check that `GET /web/verification` returns
`"enabled": true`. Rebuild the CLI when updating Verified Factory.

Run the read-only status comparison and application checks separately.
The route census includes expected client errors and unavailable services.
A matching status alone does not verify a successful provider call.

```sh
cargo build --locked --manifest-path verification/legacy-rust/tools/native-smoke/Cargo.toml
smoke=verification/legacy-rust/tools/native-smoke/target/debug/native-smoke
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

## Velvet feeder

`velvet-feed` launches the native Rust feeder in `verification/legacy-rust/velvet-feeder-rs`:

- **Lanes** are Factory projects, one per model. The feeder limits each lane to three cards in Planning or Execute and eight active cards overall. Three parked cards pause new intake.
- **Dispatch** picks ready, non-epic, open beads that are unassigned or assigned to Lewis, in priority order. It marks each bead in progress as `scarlett-factory` (`bd --actor scarlett-factory`), creates a card titled `[vb-id] title`, and moves it to Planning. Beads held by other agents are skipped.
- **Settle:** a card whose pull request merged closes its bead. A canceled card releases the bead. A card that finished without a merge gets a comment asking a person to decide.
- **Sync:** every pass that changes a bead pushes the beads database to DoltHub. A failed push is retried on the next pass.
- **State** lives in `~/.local/state/scarlett/velvet-feeder.json`.

`velvet-merge` launches the native Rust merger in `verification/legacy-rust/velvet-merge-rs`. Run one pass with `velvet-merge merge --once`; without `--once` it repeats every 5 minutes.

Run one pass by hand with `velvet-feed feed --once`; without `--once` it repeats every 2 minutes. The wrapper builds and runs the locked Rust crate.

Agent sessions run under `~/src/isoloated/scarlett/<session-id>/`, each with its own `TMPDIR` in `.tmp/`.

## Services and logs

The legacy Velvet feeder unit, `deploy/systemd/scarlett-velvet-feeder.service`, reads `~/.config/scarlett/env`, which holds `PATH` entries for tools such as `bd`, `jj`, `gh`, and `cargo`. The native workers read `~/.config/scarlett/fleet.env` instead.

The Rust server listens on `127.0.0.1:4112` and reads `~/.config/scarlett/native.env`. The `install-native-user-service` installer stages the server, Dioxus UI and both native worker units. It leaves service state unchanged. Use a private database copy during evaluation. Keep the original encryption key when restoring existing credentials. Stop the old writers before switching databases so the two runtimes cannot overwrite each other's changes.

[Repository configuration and approval tests](verification/legacy-rust/parity/README.md#working-phases-and-repository-checkouts) cover pinned checkouts, private HTTPS certificate authorities, and new-branch publication. Git transport uses the token named in the repository mapping. The GitHub personal tokens on the Connections page are separate integration credentials.

Check the native units after installation with the following commands.

```bash
systemctl --user status scarlett-native scarlett-native-velvet-feeder scarlett-native-velvet-merge
journalctl --user -u scarlett-native -f
curl --fail http://127.0.0.1:4112/ready
```

The legacy feeder may still be installed separately and reads `FACTORY_URL` from `~/.config/scarlett/env` (default `http://127.0.0.1:4111`). It is not part of the native installer.

The velvet beads database server logs to `~/src/velvet-ballistics/.beads/dolt-server.log`.

## Configuration

Use the [normalized Scarlett Factory specification](verification/scarlett-v4/ScarlettFactory.md) for interface contracts and configuration details. The source bundle is available locally at `~/Downloads/12-19-Scarlett-v4-cleaned.zip`; do not copy it into this repository. Extract it outside the checkout only if you need an artifact not included with the normalized specification.

## What it uses

The native service uses Rust crates under `verification/legacy-rust/`:

| Service     | Provider                                   | Configured by                       |
| ----------- | ------------------------------------------ | ----------------------------------- |
| Storage     | PostgreSQL with pgvector                   | `DATABASE_URL`                      |
| Auth        | Native routes remain incomplete | —                    |
| Source code | GitHub access token or GitHub App, and/or GitLab access token | `GITHUB_ACCESS_TOKEN` (or `gh` login), `GITHUB_APP_*`, `GITLAB_*` |
| Sandboxes   | Local — agent commands run on this machine | —                                   |
| Secrets     | AES encryption of stored credentials       | `FACTORY_CREDENTIAL_ENCRYPTION_KEY` |

Coverage and known gaps are tracked in the [route gap ledger](verification/legacy-rust/parity/web-route-native-gaps.md) and [native UI gap ledger](verification/legacy-rust/parity/ui-native-only-gaps.md).

> [!WARNING]
> Local sandboxes run agent commands as the server's user, with access to its files and network. Use them only on a machine dedicated to this Factory. For shared or multi-tenant hosts, replace `LocalFactorySandbox` with an isolated provider such as `E2BFactorySandbox`.

## Native service entrypoints

The native candidate is installed and managed through `install-native-user-service` and the user units in `deploy/systemd/`. It requires `DATABASE_URL` and `FACTORY_CREDENTIAL_ENCRYPTION_KEY`; configure these in `~/.config/scarlett/native.env`. The server binds to loopback on port 4112. Unported routes may return `501 native_route_unavailable`.

## Run your first issue

1. Open **Settings → Work Intake → GitHub issues**. Enable **Sync GitHub issues** and select your repository.
1. Create a small GitHub issue, such as adding contribution guidance to the repository's README.
1. Find the issue in **Work → Intake**, select **Investigate**, and open its session to follow the agent's work.

See the [normalized Scarlett Factory specification](verification/scarlett-v4/ScarlettFactory.md) for interface contracts, model providers, repository integrations, authentication, storage, and sandbox options.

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

Point `DATABASE_URL` at the evaluation database. For a copy that includes encrypted credentials, set `FACTORY_CREDENTIAL_ENCRYPTION_KEY` to the key that encrypted those records. For a fresh database, generate a key with `openssl rand -base64 32`. Keep the key stable across restarts and back it up securely. See [working phases and repository checkouts](verification/legacy-rust/parity/README.md#working-phases-and-repository-checkouts) for optional provider, sandbox and Git settings.

Install the Rust `wasm32-unknown-unknown` target, Dioxus CLI 0.7.12, `jq` and `curl`. The [requirements](docs/operations.md#1-requirements) section lists the rest. Keep port 4112 reserved for the service. The unit waits for `/ready` before starting dependent workers. The installer builds the locked server, Dioxus UI and both Velvet workers under `~/.local/lib/scarlett-native`, then switches the `current` link. It preserves previous releases and leaves service state unchanged.

```bash
cargo run --release --locked --manifest-path verification/legacy-rust/deploy-native-rs/Cargo.toml --bin install-native-user-service
systemctl --user daemon-reload
```

To build a release before configuring the service, run `cargo run --release --locked --manifest-path verification/legacy-rust/deploy-native-rs/Cargo.toml --bin install-native-user-service -- --stage`. This prints the release path and leaves the active release and units alone. After preparing `native.env`, pass the printed path to `cargo run --release --locked --manifest-path verification/legacy-rust/deploy-native-rs/Cargo.toml --bin install-native-user-service -- --activate /absolute/path/to/release.XXXXXXXX` and run `systemctl --user daemon-reload`. Activation updates three unit links and switches `current` without starting or restarting processes.

Enable it only for the isolated evaluation database. Check the model catalog separately because it can fail even when readiness succeeds.

```bash
systemctl --user enable --now scarlett-native.service
curl --fail http://127.0.0.1:4112/health
curl --fail http://127.0.0.1:4112/ready
curl --fail --silent --show-error http://127.0.0.1:4112/web/config/models | jq -e '.models | type == "array"'
```

Stop and disable the candidate with `systemctl --user disable --now scarlett-native.service`. These commands leave any existing `scarlett.service` unchanged.

### Reverting a native evaluation release

Back up the evaluation database before upgrading. The server unit restarts on failure, but it never switches to another release. To revert, stop the native workers and server and switch back to the last active release. After a database upgrade, do not revert the files alone. See [rollback](docs/operations.md#13-rollback).

```bash
cargo run --release --locked --manifest-path verification/legacy-rust/deploy-native-rs/Cargo.toml --bin install-native-user-service -- --rollback
systemctl --user daemon-reload
```

Rollback swaps `current` and `previous`. It requires two installed releases and an existing `native.env`. Releases from before the pause files ignore them, so a paused system starts working again. Keep the services stopped instead.

Switching files leaves the database and environment unchanged. Confirm schema compatibility or restore the matching backup into a separate evaluation database before starting the server. Repeat the health, readiness and catalog checks before restarting any workers.

Turns stay off until `SCARLETT_TURN_PROVIDER_URL` and `SCARLETT_TURN_MODEL` are both set. A successful readiness check only verifies the server. To enable dispatch against a disposable database and loopback provider, add both the provider URL and model to `~/.config/scarlett/native.env`. The unit disables dotenv loading and supplies its own private scratch directory.

### Optional local dispatch and repository profile

For repository work, create a dedicated worktree and use the absolute paths returned by `rustup which cargo` and `rustup which rustc`. Keep `rustdoc` beside those executables. For crates.io dependencies, configure [offline dependency staging](verification/legacy-rust/parity/README.md#working-phases-and-repository-checkouts) with `SCARLETT_CARGO_VENDOR`. Omit the provider key if the local provider accepts anonymous requests.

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

Use the [repository configuration guide](verification/legacy-rust/parity/README.md#working-phases-and-repository-checkouts) to bind the project and repository link to a pinned revision. For [approved publishing](verification/legacy-rust/parity/README.md#approved-remote-publishing), set `token_env` to `SCARLETT_GIT_DISPOSABLE_TOKEN` in the map and choose a fresh branch for each run. The example assumes a disposable HTTPS Git server with a private CA. Omit the CA setting for a publicly trusted certificate. Restart the evaluation service after changing its environment.

Automated dispatch accepts optional JSON profiles in `SCARLETT_ROLE_PLANNER`, `SCARLETT_ROLE_CODER`, `SCARLETT_ROLE_REVIEWER` and `SCARLETT_ROLE_REPAIR`. For example, `{"model":"qwen4-35b-a3b","instructions":"Review the change and report findings.","allowed_tools":["factory_read_file"]}` restricts a reviewer to reading files. Profiles can only remove available tools. An explicit session model selection takes precedence over the profile's local model.

### Native Velvet workers

The optional `scarlett-native-velvet-feeder.service` and `scarlett-native-velvet-merge.service` units start the native server as a dependency and target `http://127.0.0.1:4112`. Each runs a compiled binary directly. The worker PATH includes mise shims, Cargo and local binaries. Check availability of `bd`, Git, `gh`, JJ and the repository's build tools in the service account.

The workers can modify tickets, publish changes and merge approved work. A separate database alone does not isolate them. Set the [merge worker settings](docs/operations.md#14-merge-worker-settings) before you enable them. Test under a separate account with a matching disposable `~/src/velvet-ballistics` checkout, fixture tickets, test remotes and no production credentials. Keep the legacy workers stopped for the same queue.

```bash
systemctl --user start scarlett-native-velvet-{feeder,merge}.service
journalctl --user -u scarlett-native-velvet-feeder -u scarlett-native-velvet-merge
systemctl --user stop scarlett-native-velvet-{feeder,merge}.service
```

## Troubleshooting

- **Service:** Check `scarlett-native.service` status and logs, then query `/health` and `/ready` on port 4112.
- **Port changes:** The shipped native service binds to loopback port 4112.
- **Missing issues:** Check repository access and your **Work Intake** selections.
- **Start limit:** If systemd refuses a start with `start-limit-hit`, fix the cause, run `systemctl --user reset-failed <unit>`, then start the unit again.
- **Verifier:** `scarlett-native-verifier.service` does not start if `verifier.env` or `policy.json` is missing. See [verifier setup](docs/operations.md#4-verifier-setup).

See the [native service configuration](deploy/native.env.example) and [normalized specification](verification/scarlett-v4/ScarlettFactory.md) for additional details.

## License

Apache-2.0
