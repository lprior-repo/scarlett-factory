# Operating Scarlett

Use a dedicated Linux host and a private evaluation database. Local sessions run as the service user. Offline Cargo checks do not isolate the entire service. Never expose the loopback listener through a tunnel or reverse proxy.

## Install and start

Run commands from the repository root as the service user. Install Rust, the `wasm32-unknown-unknown` target, Dioxus CLI 0.7.12, `jq` and `curl`. Provision PostgreSQL with pgvector. Run `bash scripts/release-gate.sh tools` to check the additional [release prerequisites](../scripts/require-tool.sh).

```sh
mkdir -p ~/.config/scarlett
cp --no-clobber deploy/native.env.example ~/.config/scarlett/native.env
chmod 600 ~/.config/scarlett/native.env
```

Edit the private copy of [native.env.example](native.env.example). Set `DATABASE_URL` and `FACTORY_CREDENTIAL_ENCRYPTION_KEY`. For a new database, generate a key with `openssl rand -base64 32`. Back it up securely. A restored database needs its original key. Startup can migrate the schema. Leave dispatch off until you intend to run pending work.

```sh
scripts/install-service.sh
systemctl --user daemon-reload
systemctl --user enable --now scarlett-native.service
curl --fail http://127.0.0.1:4112/health
curl --fail http://127.0.0.1:4112/ready
curl --fail --silent --show-error http://127.0.0.1:4112/web/config/models | jq -e '.models | type == "array"'
```

Open `http://127.0.0.1:4112/dioxus/`. The installer builds the server and web UI, installs both user units and switches `~/.local/lib/scarlett-native/current` without restarting services. Use `scripts/install-service.sh --stage` to build only, then `scripts/install-service.sh --activate /absolute/path/to/release.XXXXXXXX` with the printed release path.

The unit ignores checkout dotenv files. Restart `scarlett-native.service` after changing `native.env`. Inspect `systemctl --user status scarlett-native` and `journalctl --user -u scarlett-native -f` for failures. The installed `dev` binary is `~/.local/lib/scarlett-native/current/scarlett-native`.

## Model routing

Choose one mode. Without either, agent turns stay off. `/ready` does not test inference.

- **Direct:** set `SCARLETT_TURN_PROVIDER_URL` and `SCARLETT_TURN_MODEL`. Set `SCARLETT_TURN_PROVIDER_KEY` only if required. For local-only evaluation, use a local provider without marketplace forwarding.
- **Embedded Auto:** set `SCARLETT_ROUTER_LISTEN=127.0.0.1:11410` and omit the direct URL. The [server](../crates/scarlett-server/src/model_router.rs) uses `http://127.0.0.1:11410/v1` and defaults to `auto` when `SCARLETT_TURN_MODEL` is unset. Match the endpoint in the funding policy. Supply a Surplus key in `SCARLETT_TURN_PROVIDER_KEY` for marketplace access. `SCARLETT_ROUTER_LOCAL=true` enables local GPU routes and permits startup without a key. It does **not** enforce local-only routing. Marketplace requests send prompts and code to third-party sellers.

Embedded marketplace forwarding is denied unless `SCARLETT_ROUTER_DESTINATION_APPROVALS` points to a server-controlled JSON file loaded at startup. Only trusted administrators should be able to write it. Use a separate high-entropy provider key for each organization, project and approving principal. Each key may appear once. Set `credential_sha256` to the hex SHA-256 digest of the raw key without a newline, not the key itself. Restart after changes or revocation. Every eligible seller must be listed; a missing file setting allows only local routes. Invalid files prevent startup.

```json
[{"credential_sha256":"<64 hex digits>","organization":"org","project":"project-a","principal":"approver","gateway":"https://api.surplusintelligence.ai","sellers":["seller-a"]}]
```

Optional JSON profiles in `SCARLETT_ROLE_PLANNER`, `SCARLETT_ROLE_CODER`, `SCARLETT_ROLE_REVIEWER` and `SCARLETT_ROLE_REPAIR` can restrict tools. Explicit session model selections override a role's local model. Local sessions default to `~/.scarlettcode/web/sandboxes`; `SCARLETTCODE_LOCAL_SANDBOX_ROOT` overrides it. See [repository checkouts](../docs/repository-checkouts.md) for pinned runs and sandbox tools.

## Spending controls

Set `SCARLETT_FUNDING_POLICY` to the absolute path of a [policy file](../crates/scarlett-runtime/src/funding_policy.rs). `projectLimitMicrousd` caps project spending and `retryPolicy.reservationMicrousd` reserves each attempt, including the first. Scarlett uses Surplus charges or looks up missing charges in request records. After ten minutes, or if lookup is impossible, it settles unknown charges at the reservation as estimates. Overruns settle at the reservation and are recorded separately. For providers without charge reports, configure `pricing` or expect the full reservation to be charged to the budget.

Use `dev fleet-control status`, `dev fleet-control held-turns` and `dev fleet-control funding-unsettled` to inspect state. Check `dev fleet-control funding-settle --help` before manual settlement. Configure `SCARLETT_DISPATCH_PAUSE_FILE` to block new starts while that file exists.

## GitLab review setup

1. Set `GITLAB_ACCESS_TOKEN` in the private service environment. For a group token set `GITLAB_ACCESS_TOKEN_TYPE=group`. For a self-managed instance set `GITLAB_BASE_URL`. Restart and check **Settings → Connections**.
2. In repository settings choose **Load GitLab projects**, select the project and **Register GitLab project** if needed. Connect the installation, select the repository and choose **Link repository**. Keep the link ID for the repository map.
3. **Linking does not subscribe the project.** Routing edits rules, not subscriptions. Inspect `GET /web/intake/config` and `GET /web/intake/bindings` locally. Use the encoded source `id` from `GET /web/gitlab/projects`, not the link ID.
4. Use the [intake API](../crates/scarlett-server/src/api/intake/intake-mutation-route.rs) to enable `gitlab` with `PUT /web/intake/config`. Preserve existing `sourceIds` when adding the source. Bind it with `PUT /web/intake/bindings` using `integrationId` (`gitlab`), `sourceId` and `factoryProjectId`. **Rebinding moves the source away from its previous project.** Read both settings back. The [poller](../crates/scarlett-server/src/api/gitlab/gitlab-backlog.rs) checks batches of open MRs every 30 seconds. A full sweep can take multiple ticks.
5. To post notes, grant comment access and set `SCARLETT_REVIEW_COMMENTS`, then restart. The [allowlist](../crates/scarlett-server/src/api/source_control/review-comments.rs) takes comma-separated entries such as `gitlab:gitlab.com/12345,github:example/repo`. Use the numeric GitLab project ID. Leave it unset for board-only verdicts. A note is not an approval or merge.

For GitHub use `GITHUB_ACCESS_TOKEN` or the GitHub App settings in [.env.example](../.env.example). Git transport credentials in the repository map are separate from integration credentials.

## Upgrade and rollback

Before upgrading, run `scripts/backup-native.sh --env-file "$HOME/.config/scarlett/native.env" "$HOME/scarlett-backups"`. Activation checks for a backup newer than the installed release. Keep the database, key and configuration together for recovery.

To revert, stop the service first. `scripts/install-service.sh --rollback` swaps `current` and `previous` but does not restore the database or environment. If the schema changed, use [restore-native.sh](../scripts/restore-native.sh) with a separate empty database and the matching backup. Confirm the database URL and key before restarting. Run `systemctl --user daemon-reload`, start the service and repeat the readiness and catalog checks. Use `systemctl --user disable --now scarlett-native.service` to stop the evaluation.
