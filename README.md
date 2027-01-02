# Scarlett — self-hosted software factory

[The Living Factory (Necron plan)](NECRON-LIVING-FACTORY.md)

Scarlett turns work items into plans, tested changes and code reviews. The Rust server (`dev`) runs on loopback with PostgreSQL and a Dioxus web interface. Evaluate it on a dedicated host with a disposable database. A working board does not mean a model, verifier or remote repository is connected.

## Start here

- **Run Scarlett:** [Install](#install-and-start) · [Route models and control spending](#model-routing) · [Connect a repository](#repository-checkouts) · [Configure reviews](#gitlab-review-setup) · [Back up or roll back](#upgrade-and-rollback).
- **Check a change:** [Verification](#verification) · [Workflow recovery](#workflow-recovery) · [Requirements](docs/requirements/).
- **Understand the project:** [Goal and acceptance criteria](docs/scarlett-goal.md) · [Factory design](docs/superpowers/specs/2026-12-24-scarlett-factory-design.md) · [Workflow contract](docs/superpowers/specs/2026-12-24-scarlett-factory-design.md#224-scarlett-yaml-contract).

## What Scarlett can do

| Task | What to expect |
| --- | --- |
| Organize work | Create cards, edit boards and order intake rules. The [Work board](crates/scarlett-runtime/src/boards/work_seed.rs) includes Intake, Triage, Planning, Building and Review. Its working phases start manually by default, and submitted plans need approval. |
| Connect repositories | Link GitHub or GitLab repositories. With intake configured, Scarlett can poll open GitHub issues and GitLab merge requests. |
| Review changes | Track new MR commits on the same card and record a verdict for the reviewed commit. [Posting comments](#gitlab-review-setup) is a separate opt-in. |
| Run coding tasks | Choose a direct model or the [embedded Auto router](#model-routing). Agents can propose a patch, run sandboxed Cargo tests and request publication of the tested tree. Publishing a branch does not merge it. |
| Operate a fleet | Inspect queue capacity, blocked work, verification and usage in **Operations**. Pause intake, reconcile charges and inspect held turns with `dev fleet-control`. The daily report summarizes flow, failures, published cards and recorded costs. |

To try the board without a model, open `http://127.0.0.1:4112/dioxus/` after installation. Choose **Work → New work item**, enter a title and select **Create work item**. Reload and reopen the card to check persistence. Use **Routing** to inspect intake rules and history.

## Release qualification

1. **Finish GitLab setup in the UI.** Let operators enable intake, confirm the destination and see whether comment posting is disabled, pending or complete. Repeat the [two-push fixture](crates/scarlett-server/src/api/gitlab/gitlab-backlog-tests.rs) on a hosted test project with a real reviewer: one MR, one card and one comment updated to the second commit.
2. **Qualify embedded model routing.** Test the [local model and scoring baseline](crates/ai-deals-core/src/domain.rs) separately. Confirm that local requests reach Muse Glimmer and that requests, streamed replies, errors and logs redact secrets.
3. **Qualify a release from a clean checkout.** Run the [release gate and publication checks](#verification). Keep evidence for the tested revision, including refusal of invalid receipts. Health checks and archived model results are not release evidence.

## Code layout

`scarlett-core` makes deterministic decisions, `scarlett-runtime` runs adapters and workers, `scarlett-server` serves HTTP, and `scarlett-web` builds the UI. Run `cargo run --locked -p scarlett-server --example architecture` from the repository root to check package boundaries.

License: Apache-2.0. See [third-party notices](THIRD-PARTY-NOTICES.md) and [contributor instructions](AGENTS.md).

## Install and start

Use a non-root service account on a dedicated Linux host. Local sessions run as that account. Keep the listener on loopback; do not expose it through a proxy or tunnel. Run commands from the checkout root. Install Rust with `wasm32-unknown-unknown`, Dioxus CLI 0.7.12, `jq`, `curl` and PostgreSQL with pgvector. Check [release prerequisites](scripts/require-tool.sh) with `bash scripts/release-gate.sh tools`.

```sh
mkdir -p ~/.config/scarlett
cp --no-clobber deploy/native.env.example ~/.config/scarlett/native.env
chmod 600 ~/.config/scarlett/native.env
```

In the private copy of [native.env.example](deploy/native.env.example), set `DATABASE_URL` and `FACTORY_CREDENTIAL_ENCRYPTION_KEY`. Generate a key for a **new** database with `openssl rand -base64 32`; back it up securely. A restored database needs its original key. Startup can migrate the schema. Leave model dispatch off until you intend to execute pending work.

```sh
scripts/install-service.sh
systemctl --user daemon-reload
systemctl --user enable --now scarlett-native.service
curl --fail http://127.0.0.1:4112/health
curl --fail http://127.0.0.1:4112/ready
curl --fail --silent --show-error http://127.0.0.1:4112/web/config/models | jq -e '.models | type == "array"'
```

The [installer](scripts/install-service.sh) builds the server, Git helper and web UI, installs the user units and switches `~/.local/lib/scarlett-native/current`. It does **not** restart services. To separate build and activation, use `--stage` and then `--activate` with the printed absolute release path. The installed `dev` executable is `~/.local/lib/scarlett-native/current/scarlett-native`. The unit ignores checkout dotenv files. After editing `native.env`, run `systemctl --user restart scarlett-native.service`. Inspect `systemctl --user status scarlett-native` and `journalctl --user -u scarlett-native -f` for failures.

### Model routing

`/ready` does not test inference. A provider receives prompts and history. Choose one mode:

- **Direct:** set `SCARLETT_TURN_PROVIDER_URL`, `SCARLETT_TURN_MODEL` and, if required, `SCARLETT_TURN_PROVIDER_KEY`. For local-only evaluation use a local provider without forwarding.
- **Embedded Auto:** set `SCARLETT_ROUTER_LISTEN=127.0.0.1:11410` and omit the direct URL. The [router](crates/scarlett-server/src/model_router.rs) uses `http://127.0.0.1:11410/v1` and defaults to `auto` when the model is unset. Match that endpoint in the funding policy. `SCARLETT_ROUTER_LOCAL=true` enables local GPU routes and permits startup without a key. It does **not** guarantee local-only routing.

Marketplace forwarding sends prompts and code to third parties. Supply a provider key and point `SCARLETT_ROUTER_DESTINATION_APPROVALS` at an administrator-controlled JSON file. List every eligible seller. Use a distinct high-entropy key per organization, project and approving principal; list each key once by its raw SHA-256 hex digest (no trailing newline), never the key itself. Without approvals only local routes are allowed. Invalid files prevent startup. Restart after changes or revocation.

```json
[{"credential_sha256":"<64 hex digits>","organization":"org","project":"project-a","principal":"approver","gateway":"https://api.surplusintelligence.ai","sellers":["seller-a"]}]
```

JSON profiles in `SCARLETT_ROLE_PLANNER`, `SCARLETT_ROLE_CODER`, `SCARLETT_ROLE_REVIEWER` and `SCARLETT_ROLE_REPAIR` can restrict tools. An explicit session model overrides the role model. `SCARLETTCODE_LOCAL_SANDBOX_ROOT` overrides `~/.scarlettcode/web/sandboxes`.

Set `SCARLETT_FUNDING_POLICY` to an absolute, nonsymlink [policy file](crates/scarlett-runtime/src/funding_policy.rs). `projectLimitMicrousd` caps project spending; `retryPolicy.reservationMicrousd` reserves each attempt, including the first. Configure pricing for providers without reported charges or budget for the full reservation. Unresolved charges can settle as estimates at the reservation; check overruns separately. Use `dev fleet-control status`, `held-turns` and `funding-unsettled` under the same subcommand. Read `dev fleet-control funding-settle --help` before manual settlement. An existing file at `SCARLETT_DISPATCH_PAUSE_FILE` blocks new starts.

### Repository checkouts

Set `SCARLETT_CARGO` and `SCARLETT_RUSTC` to absolute executables alongside rustdoc. Set a dedicated `SCARLETT_SANDBOX_WORKTREE`. The unit supplies a private `SCARLETT_SANDBOX_TEMP`; for manual launches or overrides, supply and clean your own scratch directory. Check for abandoned `scarlett-run-*` directories after crashes. Install `/usr/bin/bwrap` 0.10.0 or newer, `/usr/bin/prlimit`, `/usr/bin/timeout` and Git (`/usr/bin/git` unless `SCARLETT_GIT` overrides it).

Cargo runs offline with a private home. In a trusted copy of the pinned revision, run `cargo vendor --locked --versioned-dirs /absolute/path/to/vendor`. Set `SCARLETT_CARGO_VENDOR` to that directory outside both worktree and scratch. Keep it synchronized with the lockfile; handle Git dependencies separately. Approvals for `run_cargo_check` and `run_cargo_test` may select a repository-relative `directory` containing real `Cargo.toml` and `Cargo.lock` files. Omit it for the root. Sibling dependencies remain visible through the read-only checkout.

Configure `GITHUB_ACCESS_TOKEN` or the GitHub App settings in [.env.example](.env.example). In repository settings choose **Load GitHub repositories → Connect installation**, select a repository with push access and choose **Link repository**. Save the link ID. Integration credentials, per-user settings and Git transport credentials are separate.

Point `SCARLETT_LOCAL_REPOSITORY_MAP` to an absolute, operator-managed JSON file outside the worktree and scratch. Use the project UUID, repository **link** UUID (omit only for an unlinked project), and full commit hash. For a local mirror replace `remote_url` with `"mirror_path":"/srv/scarlett/mirrors/project.git"` and remove `token_env` and `publish_branch`.

```json
[{
  "org_id": "local", "factory_project_id": "<project-id>",
  "project_repository_id": "<link-id>", "revision": "<full-commit-hash>",
  "remote_url": "https://github.com/example/project.git",
  "token_env": "SCARLETT_GIT_PROJECT_TOKEN", "publish_branch": "scarlett/work-123"
}]
```

Mapped runs fetch a pinned commit into a private checkout. Missing or ambiguous mappings fail closed; direct turns have no repository access with a map. Without one, trusted unlinked sessions can use the configured worktree. Use canonical HTTPS without credentials, query, fragment or redirects. HTTP is only for an explicit loopback `127.0.0.1` port. Set `SCARLETT_GIT_CA_FILE` to an absolute PEM bundle for a private CA; this disables HTTP. For private access, put a repository-scoped token in the named `SCARLETT_GIT_*` variable. Omit `token_env` for anonymous fetch.

**Omit `publish_branch` for read-only use.** For new-branch [publication](crates/scarlett-server/src/api/sessions/turn-repository.rs), select a fresh candidate branch, approve each tool separately and review the entire unified patch. Use regular files only, not deletions, renames, mode changes, symlinks or submodules. Run an unfiltered `run_cargo_test` for the package with at least one test and satisfy `.scarlett-verification-policy.json` on the pinned base. A check alone is insufficient. Match the `factory_apply_patch` tree hash to `factory_publish`; a new patch invalidates previous evidence. Creating the branch at the pinned parent does not open or merge a pull request.

### GitLab review setup

1. Set `GITLAB_ACCESS_TOKEN`, `GITLAB_ACCESS_TOKEN_TYPE=group` for a group token, and `GITLAB_BASE_URL` for self-managed instances. Restart and check **Settings → Connections**.
2. In repository settings choose **Load GitLab projects**, register the project if needed, connect the installation and **Link repository**. Keep the link ID for the repository map. Linking is not a subscription.
3. Read `GET /web/intake/config` and `GET /web/intake/bindings`. Use the encoded source `id` from `GET /web/gitlab/projects`, not the link ID. In the [intake API](crates/scarlett-server/src/api/intake/intake-mutation-route.rs), enable `gitlab` with `PUT /web/intake/config`, preserving existing `sourceIds`. Bind `integrationId` (`gitlab`), `sourceId` and `factoryProjectId` via `PUT /web/intake/bindings`. **Rebinding moves the source.** Read both settings back. A full [poll](crates/scarlett-server/src/api/gitlab/gitlab-backlog.rs) can take multiple batches.
4. For board comments grant note access, set the [allowlist](crates/scarlett-server/src/api/source_control/review-comments.rs) `SCARLETT_REVIEW_COMMENTS=gitlab:gitlab.com/12345,github:example/repo` with your numeric GitLab project ID and restart. Leave it unset for board-only verdicts.

**Separate group-wide reviewer:** The [group worker](crates/scarlett-server/src/gitlab_group_review.rs) posts informational notes on open GitLab.com MRs independently of board subscriptions. It never approves or merges. Enable only if `http://127.0.0.1:11400/v1/chat/completions` is trusted with all group diffs. The router settings do not redirect it. The endpoint must return one `stop` choice and a real model name, not `local` or `auto`.

Set `SCARLETT_GITLAB_GROUP_REVIEW_ENABLED=true`, `SCARLETT_GITLAB_GROUP_REVIEW_GROUP` to the subgroup or group path, `SCARLETT_GITLAB_GROUP_REVIEW_AUTHOR_ID` to the token owner's numeric ID and `SCARLETT_GITLAB_GROUP_REVIEW_STATE_DIR` to an absolute service-owned directory (0700). Set `SCARLETT_GITLAB_GROUP_REVIEW_TOKEN` with group, subgroup and project read access and note write access; otherwise the worker looks for `GITLAB_ACCESS_TOKEN`. Restart. Disable with `false`; offline mode or a deployment ID also disables it.

The worker waits five minutes before each pass and respects dispatch pause. Keep `lock` and `chunks/` private and monitor cache size. Inspect `current`, `published`, `deferred` and `failed` logs. An empty or lock-contended pass is not coverage. Passes are capped at two hours; MR attempts at ten minutes each, three attempts, then a 15-minute in-memory deferral for that head. Check permissions, duplicate or malformed publisher notes, inventory (10,000 MRs) and [diff limits](crates/scarlett-server/src/gitlab_group_review/diff.rs) on failure. The worker checks the revision around the diff and reads the note back after publication; a racing push can require reconciliation. Only zero findings **and** zero binary changes yield `approved`. Chunked analysis cannot inspect binaries or run tests.

### Upgrade and rollback

Before upgrading run `scripts/backup-native.sh --env-file "$HOME/.config/scarlett/native.env" "$HOME/scarlett-backups"`. Activation requires a backup newer than the current release. Preserve the matching database, key and configuration securely. To revert, stop the service and run `scripts/install-service.sh --rollback`. This swaps `current` and `previous`, not the database or environment. If the schema changed, use [restore-native.sh](scripts/restore-native.sh) with a separate empty database. Check the URL and key, reload user units, start the service and repeat the readiness and model checks. End evaluation with `systemctl --user disable --now scarlett-native.service`.

## Workflow recovery

The [owner API](crates/scarlett-runtime/src/flow/owner/api/suspend.rs) lists live `ask` payloads in a consistent snapshot, excluding asks hidden by execution cancellation. `suspensions` fails above 4,096 waiting steps; `suspension_listing` can return `complete: false`. Submit bounded safe JSON via `resume` or `resume_only`. `Accepted` queues the first answer, `Duplicate` confirms identical data and `Conflict` preserves the first answer. Check execution (`Stale`), active ask (`NotSuspended`), project/run (`Missing`) and final status (`Ended`). `resume_only` cannot choose among several asks (`Ambiguous`) or infer uniqueness from incomplete data (`Truncated`).

[Restart](crates/scarlett-runtime/src/flow/owner/api/restart.rs) resolves one run's in-flight steps without rerunning settled work. `Missing`, `Settled` and `Idle` need no retry. Respect live claims (`Owned`) and let the new shard owner resolve dead-owner local leases (`AwaitingTakeover`). `Resumed` separates requeued steps from worker/workspace losses. Record `Interrupted` immediately: cancelled, killed and uncertain stops are not failures and may disappear from later responses. On `Uncertain` inspect completed, stopped and unresolved steps before proceeding.

`owner::inspect` reports up to 100 [message rejections](crates/scarlett-runtime/src/flow/store/rejections.rs) per run plus `rejections_dropped`. Unknown keys, malformed bodies and stale controls or cancels are recorded atomically with consumption under the owner fence. Use `external:` for `send` keys. Stale rechecks are consumed silently; corrupt internal keys halt execution. Credential-like keys are redacted.

## Verification

Use a clean checkout and disposable data. Record revision, tool versions and evidence. Run `bash scripts/release-gate.sh` for the [release gate](scripts/release-gate.sh); select `tools`, `crates`, `web-wasm`, `database`, `postgres-safety`, `board-browser` or `speed` for a focused check. Browser checks need Chromium and a matching ChromeDriver. For offline builds use cached dependencies and `CARGO_NET_OFFLINE=true`. Stage the locked server and full web output from one revision with [tools/package](tools/package/), verify the relocated manifest and launch from a clean directory with separate configuration. Never package credentials, databases or checkouts.

- **Local publication:** serve a model at `http://127.0.0.1:11001/v1/models` and run `bash scripts/second-host-acceptance.sh publish`. Inspect `verification/second-host/` for a failing parent, passing published change, replay and refused conflicting publication. This uses disposable PostgreSQL and a loopback remote, not hosted delivery. Build `dev`, the [acceptance example](crates/scarlett-server/examples/acceptance.rs) and `factory-cli` into the same absolute `CARGO_TARGET_DIR` for separate `bash scripts/verified-one.sh reject-stale` checks; also run `reject-receipt`, `reject-unsigned`, `reject-expired`, `reject-policy`, `reject-authority` and `reject-inference`.
- **Independent receipts:** the [verifier unit](deploy/systemd/scarlett-native-verifier.service) runs `dev verify serve`. Supply `verifier.env` and `policy.json` under `~/.config/scarlett/verifier/` with the pinned toolchain and policy. Activation can create keys, not those files. Exclude database and provider credentials.
- **Workspace review:** install `cargo install --locked --path verification/verified-factory/crates/factory-cli --root "$HOME/.local"` from a persistent checkout. Set `SCARLETT_VERIFICATION_CLI` and `SCARLETT_VERIFICATION_ROOT` to the absolute paths of the installed `bin/factory-cli` and [workspace](verification/verified-factory/). Restart and check `GET /web/verification` for `enabled: true`. **Settings → Verification** reviews this workspace, not a user patch. On `POST /web/verification/review` read `certificate.approved`, not just HTTP 200; 409 means busy, 503 unconfigured, 502 CLI failure. The latest certificate is in memory only. Enable `SCARLETT_LOCAL_OBSERVABILITY=1` only on a dedicated single-user database; records are unscoped. `SCARLETT_PROVIDER_REGISTRY` is public metadata, not model authorization.
- **Fuzzing:** install nightly and `cargo-fuzz` 0.13.1. Replay with `cargo run --locked --offline --manifest-path verification/fuzz/smoke/Cargo.toml`; use `cargo run --locked -p scarlett-requirements -- fuzz-pr` or `fuzz-nightly` for campaigns. Preserve crashes from `verification/fuzz/artifacts/`.

### Human answers

[FlowHumanAnswer](verification/tla/FlowHumanAnswer.tla) models one question, two executions, two attempts, two owner epochs, two bodies and lost replies. It assumes atomic eligibility, deduplication and settlement. A deadline or committed root cancellation blocks a first answer before owner processing; an old owner cannot acknowledge after handoff. The recorded safety search reached 532 distinct states. It is bounded design evidence, not proof of liveness, SQL isolation, authorization or Rust behavior.

```sh
mkdir -p target/flow-human-answer
tlc -workers 1 -noGenerateSpecTE -metadir target/flow-human-answer/FlowHumanAnswer -config verification/tla/FlowHumanAnswer.cfg verification/tla/FlowHumanAnswer.tla
```

Repeat with each `FlowHumanAnswer-*.cfg`, using a distinct metadata directory and `-dumpTrace json` with a distinct output filename. Require the intended invariant failure, not a parse error or deadlock: `Scoped` for old execution/attempt, `CancelFenced`, `TimeoutFenced`, `ConflictRejected`, `Once` for repeated writes and `OwnerFenced` for stale saves. The `-covers` witness must violate `CoverageNotReached` while preserving `Safety`.

### Focused evidence

| Check | How to reproduce and interpret it |
| --- | --- |
| Fleet and leases | `cargo run --locked -p scarlett-core --example fleet_trial -- --smoke`; in `verification/tla` use `tlc -config Fleet400-smoke.cfg Fleet400.tla`. `Fleet400-pause-witness.cfg` deliberately seeks promotion of an existing reservation during pause. In `verification/lean` run `lake build +ScarlettVerification.LeaseProtocol`. |
| Control plane | In `verification/verified-factory` run `cargo test --locked -p conformance` (add `--features quint-mbt` with Quint installed) and `cargo test --locked -p shell --features sim`. |
| Recorded verdicts | In [the isolated validator](verification/scarlett-flow/slice/) run `cargo test --locked` and `cargo run --locked`. Require ten ordered clean lanes bound to receipt evidence, reject swapped proofs, malformed data and inconsistent exit codes without leaking diagnostics. Synthetic records do not certify production. |
| Review fragments | Run `cargo kani list --format json` in `verification/kani`. From the root run `cargo test --manifest-path verification/kani/gitlab-review/Cargo.toml` for multibyte cuts and `cargo kani --manifest-path verification/kani/gitlab-review/Cargo.toml -j 1 --harness proofs::fragment_len_never_exceeds_the_batch_limit_or_the_patch` for bounds. Select each [harness](verification/kani/gitlab-review/src/lib.rs) separately; long multibyte patches use ordinary tests. |
| Verdict header | In `verification/verus/gitlab-review` run `verus approval_proof.rs` for the [shared predicate](verification/verus/gitlab-review/approval.rs); from the root run `cargo test -p scarlett-server --bin dev gitlab_group_review::notes` for rendering. |
| Note publication | In [the writer models](verification/tla/gitlab-review/) use `tlc -noGenerateSpecTE -config GitLabReview.cfg GitLabReview.tla`. Select each matching config, using `GitLabReviewSettling.tla` for settling. Moving revisions test safety. Liveness requires truthful stable reads or bounded changes and stale reads with strong fairness for landing writes. The stable stale adverse case should violate convergence and retry resolution. |

### Optional goal turns

If you use the [goal plugin](tools/rig-goal/), check `rig plugin list` before registering it. Only if `/goal` is absent, `rig plugin add goal::GoalPlugin --path ./tools/rig-goal` registers this checkout globally. Keep it available, run `rig plugin check --build` and reload. On an idle root agent use `/goal start --turns 4 <objective>` (1–8,192 bytes), `/goal status`, `/goal pause`, `/goal resume --turns 2` or `/goal clear`. Only start and resume authorize turns. The default eight turns (1–100) include the initial prompt and do not cap spend. Pause and clear do not interrupt an active turn. Restored goals require explicit resume; forks start empty. Do not save secrets in objectives or reports. End a turn with `GOAL_COMPLETE:` and evidence, `GOAL_BLOCKED:` and a decision needed, or `GOAL_CONTINUE:` and progress. Independently check completion claims.
