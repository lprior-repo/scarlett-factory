# Scarlett — customized Mastra Factory

Scarlett is a self-hosted [Mastra Factory](https://factory.mastra.ai/) customized to work velvet-ballistics beads around the clock on local LLMs (RTX 5090 and 3090 lanes), with Haiku and Luna lanes once those providers are signed in.

It runs a patched Mastra build: `vendor/*.tgz` are packed from the `factory-local-single-user` branch of the Mastra fork (local single-user auth, GitHub token mode, review fixes, and the `coAuthor: false` opt-out that keeps `Co-Authored-By` trailers out of agent commits). Rebuild them from that branch and reinstall with `npm install @mastra/<pkg>@file:vendor/<tarball>` after changing the fork.

## Velvet feeder

`scripts/velvet-feed` launches the native Rust feeder in `rust/velvet-feeder-rs`:

- **Lanes** are Factory projects, one per model. The feeder limits each lane to three cards in Planning or Execute and eight active cards overall. Three parked cards pause new intake.
- **Dispatch** picks ready, non-epic, open beads that are unassigned or assigned to Lewis, in priority order. It marks each bead in progress as `scarlett-factory` (`bd --actor scarlett-factory`), creates a card titled `[vb-id] title`, and moves it to Planning. Beads held by other agents are skipped.
- **Settle:** a card whose pull request merged closes its bead. A canceled card releases the bead. A card that finished without a merge gets a comment asking a person to decide.
- **Sync:** every pass that changes a bead pushes the beads database to DoltHub. A failed push is retried on the next pass.
- **State** lives in `~/.local/state/scarlett/velvet-feeder.json`.

`scripts/velvet-merge` launches the native Rust merger in `rust/velvet-merge-rs`. Run one pass with `scripts/velvet-merge merge --once`; without `--once` it repeats every 5 minutes.

Run one pass by hand with `scripts/velvet-feed feed --once`; without `--once` it repeats every 2 minutes. The wrapper builds and runs the locked Rust crate.

Agent sessions run under `~/src/isoloated/scarlett/<session-id>/`, each with its own `TMPDIR` in `.tmp/`.

## Services and logs

The Velvet feeder runs as a systemd user service and reads `~/.config/scarlett/env`, which holds `PATH` entries for tools such as `bd`, `jj`, `gh`, and `cargo`. Its unit is in `deploy/systemd/scarlett-velvet-feeder.service`.

The Rust server listens on `127.0.0.1:4112` and reads `~/.config/scarlett/native.env`. The [installer](deploy/install-native-user-service.sh) stages the server, Dioxus UI and both native worker units. It leaves service state unchanged. Use a private database copy during evaluation. Keep the original encryption key when restoring existing credentials. Stop the old writers before switching databases so the two runtimes cannot overwrite each other's changes.

[Repository configuration and approval tests](rust/parity/README.md#working-phases-and-repository-checkouts) cover pinned checkouts, private HTTPS certificate authorities, and new-branch publication. Git transport uses the token named in the repository mapping. The GitHub personal tokens on the Connections page are separate integration credentials.

Check the native units after installation with the following commands.

```bash
systemctl --user status scarlett-native scarlett-native-velvet-feeder scarlett-native-velvet-merge
journalctl --user -u scarlett-native -f
curl --fail http://127.0.0.1:4112/ready
```

The older feeder runs independently and reads `FACTORY_URL` from `~/.config/scarlett/env` (default `http://127.0.0.1:4111`). Both native worker loops have been tested with disposable data and simulated external tools. For an existing Node installation, use the original unit names.

```bash
systemctl --user status scarlett scarlett-velvet-feeder
journalctl --user -u scarlett -f
journalctl --user -u scarlett-velvet-feeder -f
```

The velvet beads database server logs to `~/src/velvet-ballistics/.beads/dolt-server.log`.

## Upstream template

Mastra Factory is an open source environment for building software with coding agents. Connect your repository to turn issues into plans, implementations, and reviewed pull requests.

This template runs the Factory Server entirely on infrastructure you operate, with no Mastra platform services. Keep it separate from the repository you want agents to change.

Read the [documentation](https://factory.mastra.ai/) or [watch the Mastra Factory overview](https://youtu.be/iMA-Xkhj7fU).

## What it uses

`src/mastra/index.ts` wires each service explicitly:

| Service     | Provider                                   | Configured by                       |
| ----------- | ------------------------------------------ | ----------------------------------- |
| Storage     | PostgreSQL with pgvector                   | `DATABASE_URL`                      |
| Auth        | Local single user (`LocalFactoryAuth`), no sign-in, loopback only | —                    |
| Source code | GitHub access token or GitHub App, and/or GitLab access token | `GITHUB_ACCESS_TOKEN` (or `gh` login), `GITHUB_APP_*`, `GITLAB_*` |
| Sandboxes   | Local — agent commands run on this machine | —                                   |
| Secrets     | AES encryption of stored credentials       | `FACTORY_CREDENTIAL_ENCRYPTION_KEY` |

To change a service, replace its instance in `src/mastra/index.ts`. See [Configure your Factory](#configure-your-factory).

> [!WARNING]
> Local sandboxes run agent commands as the server's user, with access to its files and network. Use them only on a machine dedicated to this Factory. For shared or multi-tenant hosts, replace `LocalFactorySandbox` with an isolated provider such as `E2BFactorySandbox`.

## Verify the original Node Factory

The Node implementation remains the reference for parity tests. Its former systemd unit is no longer shipped. Existing installations are unchanged.

1. Install dependencies with `npm install` (`npm create factory` already did this).
1. Copy `.env.example` to `.env` (`npm create factory` already did this).
1. Generate a credential encryption key and save it as `FACTORY_CREDENTIAL_ENCRYPTION_KEY`. Preserve it across restarts and deployments, and keep a protected backup.

   ```bash
   openssl rand -base64 32
   ```

1. Start the local PostgreSQL service and set `DATABASE_URL=postgres://factory:factory@localhost:54330/factory` for the verification run:

   ```bash
   npm run db:up
   ```

1. Generate a secret with `openssl rand -base64 32` and set `FACTORY_STATE_SECRET`.
1. Connect source control. For GitHub, log in with the GitHub CLI (`gh auth login`, with the `repo`, `read:org`, and `workflow` scopes) or set `GITHUB_ACCESS_TOKEN` to a classic personal access token with those scopes. Factory then acts as you: Connect GitHub records your account, the repository picker lists the repositories you can reach, and only repositories you can push to can be linked. This mode receives no GitHub webhooks. For a team or for webhook delivery, [create a GitHub App](https://factory.mastra.ai/configure/github) and set the `GITHUB_APP_*` variables instead, with the callback `http://localhost:4111/auth/github/callback`; webhook delivery then requires a publicly reachable receiver. For GitLab, set `GITLAB_ACCESS_TOKEN`.
1. Install Git and your repository's build tools on this machine, then start the verification server:

   ```bash
   npm run dev
   ```

Open http://localhost:4111. The verification server listens on 127.0.0.1 only. This npm path is for checking original Factory behavior and captured parity output.

## Run your first issue

1. Open **Settings → Work Intake → GitHub issues**. Enable **Sync GitHub issues** and select your repository.
1. Create a small GitHub issue, such as adding contribution guidance to the repository's README.
1. Find the issue in **Work → Intake**, select **Investigate**, and open its session to follow the agent's work.

Continue with the [issue-to-pull-request walkthrough](https://factory.mastra.ai/#create-your-first-pull-request).

## Configure your Factory

| Configuration                                              | What you can change                                                       |
| ---------------------------------------------------------- | ------------------------------------------------------------------------- |
| [Models](https://factory.mastra.ai/configure/models)       | Provider access, personal or organization credentials, and default model. |
| [GitHub](https://factory.mastra.ai/configure/github)       | Repository access and personal issue intake.                              |
| [Linear](https://factory.mastra.ai/configure/linear)       | Add a `LinearIntegration` to `integrations`.                              |
| [Jira](https://factory.mastra.ai/configure/jira)           | Add a `JiraIntegration` to `integrations`.                                |
| [Slack](https://factory.mastra.ai/configure/slack)         | Add a `SlackIntegration` to `integrations`.                               |
| [Auth](https://factory.mastra.ai/configure/auth)           | Replace `LocalFactoryAuth` with a hosted auth provider for multi-user use. |
| [Storage](https://factory.mastra.ai/configure/storage)     | Replace `PgFactoryStorage` with another Factory storage adapter.          |
| [Sandboxes](https://factory.mastra.ai/configure/sandboxes) | Replace `LocalFactorySandbox`, for example with `E2BFactorySandbox`.      |

## Opt-in native service candidate

The native Rust server still has unported Factory routes. Its startup checks and migrates the database schema. For evaluation, use a separate disposable copy of Factory data. Keep the live Factory database on the existing service until the remaining cutover checks pass.

Create a separate evaluation database and protect its environment file. Preserve any existing configuration when repeating setup.

The native unit sets `MASTRA_SKIP_DOTENV=true`. It reads `~/.config/scarlett/native.env` and skips the checkout’s dotenv files. Transfer only the settings you need. Keep the environment file private.

| Integration | Settings |
| --- | --- |
| GitHub | `GITHUB_ACCESS_TOKEN` or the GitHub App settings `GITHUB_APP_ID`, `GITHUB_APP_PRIVATE_KEY`, `GITHUB_APP_CLIENT_ID`, `GITHUB_APP_CLIENT_SECRET`, `GITHUB_APP_SLUG` and `GITHUB_APP_WEBHOOK_SECRET` |
| GitLab | `GITLAB_ACCESS_TOKEN`, `GITLAB_ACCESS_TOKEN_TYPE`, `GITLAB_BASE_URL`, `GITLAB_WEBHOOK_SECRET` |
| MCP | `MASTRA_FACTORY_MCP_AUTHORIZATION_SERVER`, `MASTRACODE_PUBLIC_URL` |

```bash
mkdir -p ~/.config/scarlett
cp --no-clobber deploy/native.env.example ~/.config/scarlett/native.env
chmod 600 ~/.config/scarlett/native.env
```

Point `DATABASE_URL` at the evaluation database. For a copy that includes encrypted credentials, set `FACTORY_CREDENTIAL_ENCRYPTION_KEY` to the key that encrypted those records. For a fresh database, generate a key with `openssl rand -base64 32`. Keep the key stable across restarts and back it up securely. See [working phases and repository checkouts](rust/parity/README.md#working-phases-and-repository-checkouts) for optional provider, sandbox and Git settings.

Install the Rust `wasm32-unknown-unknown` target, Dioxus CLI 0.7.12, `jq`, `flock` and `curl`. Keep port 4112 reserved for the service. The unit waits for `/ready` before starting dependent workers. The installer builds the locked server, Dioxus UI and both Velvet workers under `~/.local/lib/scarlett-native`, then switches the `current` link. It preserves previous releases and leaves service state unchanged.

```bash
deploy/install-native-user-service.sh
systemctl --user daemon-reload
```

To build a release before configuring the service, run `deploy/install-native-user-service.sh --stage`. This prints the release path and leaves the active release and units alone. After preparing `native.env`, pass the printed path to `deploy/install-native-user-service.sh --activate /absolute/path/to/release.XXXXXXXX` and run `systemctl --user daemon-reload`. Activation updates three unit links and switches `current` without starting or restarting processes.

Enable it only for the isolated evaluation database. Check the model catalog separately because it can fail even when readiness succeeds.

```bash
systemctl --user enable --now scarlett-native.service
curl --fail http://127.0.0.1:4112/health
curl --fail http://127.0.0.1:4112/ready
curl --fail --silent --show-error http://127.0.0.1:4112/web/config/models | jq -e '.models | type == "array"'
```

Stop and disable the candidate with `systemctl --user disable --now scarlett-native.service`. These commands leave any existing `scarlett.service` unchanged.

### Reverting a native evaluation release

Back up the evaluation database before upgrading. A readiness failure retries the selected release automatically. To revert, stop the native workers and server and switch back to the last active release.

```bash
deploy/install-native-user-service.sh --rollback
systemctl --user daemon-reload
```

Rollback swaps `current` and `previous`. It requires two installed releases and an existing `native.env`.

Switching files leaves the database and environment unchanged. Confirm schema compatibility or restore the matching backup into a separate evaluation database before starting the server. Repeat the health, readiness and catalog checks before restarting any workers.

The sample environment starts the HTTP server with dispatch disabled. A successful readiness check only verifies the server. To enable dispatch against a disposable database and loopback provider, add both the provider URL and model to `~/.config/scarlett/native.env`. The unit disables dotenv loading and supplies its own private scratch directory.

### Optional local dispatch and repository profile

For repository work, create a dedicated worktree and use the absolute paths returned by `rustup which cargo` and `rustup which rustc`. Keep `rustdoc` beside those executables. For crates.io dependencies, configure [offline dependency staging](rust/parity/README.md#working-phases-and-repository-checkouts) with `SCARLETT_CARGO_VENDOR`. Omit the provider key if the local provider accepts anonymous requests.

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

Use the [repository configuration guide](rust/parity/README.md#working-phases-and-repository-checkouts) to bind the project and repository link to a pinned revision. For [approved publishing](rust/parity/README.md#approved-remote-publishing), set `token_env` to `SCARLETT_GIT_DISPOSABLE_TOKEN` in the map and choose a fresh branch for each run. The example assumes a disposable HTTPS Git server with a private CA. Omit the CA setting for a publicly trusted certificate. Restart the evaluation service after changing its environment.

### Native Velvet workers

The optional `scarlett-native-velvet-feeder.service` and `scarlett-native-velvet-merge.service` units start the native server as a dependency and target `http://127.0.0.1:4112`. Each runs a compiled binary directly. The worker PATH includes mise shims, Cargo and local binaries. Check availability of `bd`, Git, `gh`, JJ and the repository's build tools in the service account.

The workers can modify tickets, publish changes and merge approved work. A separate database alone does not isolate them. Test under a separate account with a matching disposable `~/src/velvet-ballistics` checkout, fixture tickets, test remotes and no production credentials. Keep the legacy workers stopped for the same queue.

```bash
systemctl --user start scarlett-native-velvet-{feeder,merge}.service
journalctl --user -u scarlett-native-velvet-feeder -u scarlett-native-velvet-merge
systemctl --user stop scarlett-native-velvet-{feeder,merge}.service
```

## Scripts

| Script                              | What it does                                         |
| ----------------------------------- | ---------------------------------------------------- |
| `npm run dev`                       | Start the original Node Factory for local verification. |
| `npm run build`                     | Build the original Node Factory for verification.       |
| `npm run start`                     | Run the original Node production build for verification. |
| `npm run db:up` / `npm run db:down` | Start or stop the local PostgreSQL service.          |

## Troubleshooting

- **Runtime:** Use a Node.js version that matches `engines.node` in this project's `package.json`.
- **Port changes:** Set `PORT`, then update `MASTRACODE_PUBLIC_URL` and your GitHub App callback URL to match.
- **Missing issues:** Check repository access and your **Work Intake** selections. See [intake troubleshooting](https://factory.mastra.ai/troubleshooting#intake-is-empty).

See [Troubleshooting](https://factory.mastra.ai/troubleshooting) or [Environment variables](https://factory.mastra.ai/reference/configuration).

## License

Apache-2.0
